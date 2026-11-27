#![cfg_attr(not(windows), forbid(unsafe_code))]
#![cfg(windows)]

//! Versioned Windows shared-memory boundary for decoded camera frames.

use std::{
    error::Error,
    fmt, io,
    mem::size_of,
    ptr::{self, NonNull},
    sync::atomic::{AtomicU32, AtomicU64, Ordering, fence},
    time::{SystemTime, UNIX_EPOCH},
};

use capyio_core::StreamId;
pub use capyio_video::CameraMode;
use capyio_video::{VideoFrameDescriptor, VideoFrameFlags};
use capyio_windows_camera::{
    ExternalNv12FrameIngress, ExternalNv12FrameIngressError, GeneratedVideoFrame,
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
    },
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    },
    System::{
        Memory::{
            CreateFileMappingW, FILE_MAP_ALL_ACCESS, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS,
            MapViewOfFile, OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
        },
        Threading::GetCurrentProcessId,
    },
};

const CAMERA_SHARED_INGRESS_MAGIC: u32 = 0x4341_4D49;
pub const CAMERA_SHARED_INGRESS_VERSION: u16 = 2;
pub const CAMERA_SHARED_INGRESS_SLOT_COUNT: usize = 4;
const CAMERA_SHARED_INGRESS_HEADER_BYTES: usize = 256;
const CAMERA_SHARED_INGRESS_SLOT_HEADER_BYTES: usize = 64;
pub const CAMERA_SHARED_INGRESS_PAYLOAD_BYTES: usize = 3_110_400;
const CAMERA_SHARED_INGRESS_SLOT_BYTES: usize =
    CAMERA_SHARED_INGRESS_SLOT_HEADER_BYTES + CAMERA_SHARED_INGRESS_PAYLOAD_BYTES;
pub const CAMERA_SHARED_INGRESS_MAPPING_BYTES: usize = CAMERA_SHARED_INGRESS_HEADER_BYTES
    + CAMERA_SHARED_INGRESS_SLOT_COUNT * CAMERA_SHARED_INGRESS_SLOT_BYTES;
pub const CAMERA_SHARED_INGRESS_MAPPING_NAME: &str = "Global\\CapyIO.CameraIngress.v2";
#[cfg(feature = "lab-support")]
pub const CAMERA_SHARED_INGRESS_LOCAL_LAB_MAPPING_NAME: &str = "Local\\CapyIO.CameraIngress.v2.lab";
const CAMERA_SHARED_INGRESS_SDDL: &str =
    "D:P(A;;GA;;;SY)(A;;GR;;;LS)(A;;GR;;;AC)(A;;GA;;;BA)(A;;GA;;;OW)S:(ML;;NW;;;LW)";
const PIXEL_FORMAT_NV12: u32 = 1;
const COLORIMETRY_BT709_LIMITED: u32 = 1;
const FRAME_FLAG_DISCONTINUITY: u32 = 1;
#[cfg(feature = "test-support")]
const TEST_MAPPING_PREFIX: &str = "Local\\CapyIO.CameraIngress.v2.test.";
#[cfg(feature = "test-support")]
const MAX_TEST_MAPPING_NAME_UTF16: usize = 240;

#[repr(C, align(64))]
struct SharedIngressHeader {
    magic: AtomicU32,
    version: u16,
    header_bytes: u16,
    total_bytes: u32,
    slot_count: u32,
    slot_bytes: u32,
    payload_bytes: u32,
    width: u32,
    height: u32,
    frame_rate_numerator: u32,
    frame_rate_denominator: u32,
    pixel_format: u32,
    colorimetry: u32,
    producer_process_id: u32,
    writer_claim: AtomicU32,
    stream_epoch: u64,
    generation: u64,
    published_sequence: AtomicU64,
    produced_frames: AtomicU64,
    stream_id: [u8; 16],
    reserved: [u8; 152],
}

const _: () = assert!(size_of::<SharedIngressHeader>() == CAMERA_SHARED_INGRESS_HEADER_BYTES);

#[repr(C, align(64))]
struct SharedIngressSlotHeader {
    committed_publication: AtomicU64,
    generation: AtomicU64,
    sequence: AtomicU64,
    source_timestamp_nanos: AtomicU64,
    duration_nanos: AtomicU64,
    payload_bytes: AtomicU32,
    flags: AtomicU32,
    reserved: [u8; 16],
}

const _: () =
    assert!(size_of::<SharedIngressSlotHeader>() == CAMERA_SHARED_INGRESS_SLOT_HEADER_BYTES);

fn create_mapping(mapping_name: &str, sddl: &str) -> Result<HANDLE, CameraSharedIngressError> {
    let mapping_name = wide_null(mapping_name);
    let mapping_sddl = wide_null(sddl);
    let mut security_descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            mapping_sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut security_descriptor,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(last_error(
            "ConvertStringSecurityDescriptorToSecurityDescriptorW",
        ));
    }
    let security_attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security_descriptor,
        bInheritHandle: 0,
    };
    let mapping = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            &security_attributes,
            PAGE_READWRITE,
            0,
            u32::try_from(CAMERA_SHARED_INGRESS_MAPPING_BYTES).expect("the fixed mapping fits u32"),
            mapping_name.as_ptr(),
        )
    };
    let mapping_error = unsafe { GetLastError() };
    unsafe { LocalFree(security_descriptor) };
    if mapping.is_null() {
        return Err(CameraSharedIngressError::Windows {
            operation: "CreateFileMappingW",
            code: mapping_error,
        });
    }
    if mapping_error == ERROR_ALREADY_EXISTS {
        unsafe { CloseHandle(mapping) };
        return Err(CameraSharedIngressError::AlreadyOwned);
    }

    Ok(mapping)
}

pub struct CameraSharedIngressProducer {
    mapping: HANDLE,
    view: NonNull<u8>,
    stream_id: StreamId,
    stream_epoch: u64,
    generation: u64,
    writer_claimed: bool,
    validator: ExternalNv12FrameIngress,
}

// SAFETY: the mapping handle and writable view are exclusively owned by this
// value, Windows file-mapping handles/views have no thread affinity, and all
// mutation requires `&mut self`. The type is intentionally not `Sync`.
unsafe impl Send for CameraSharedIngressProducer {}

impl CameraSharedIngressProducer {
    pub fn create(
        stream_id: StreamId,
        stream_epoch: u64,
    ) -> Result<Self, CameraSharedIngressError> {
        Self::create_for_mode(stream_id, stream_epoch, CameraMode::default())
    }

    pub fn create_for_mode(
        stream_id: StreamId,
        stream_epoch: u64,
        mode: CameraMode,
    ) -> Result<Self, CameraSharedIngressError> {
        Self::create_named_mode(
            CAMERA_SHARED_INGRESS_MAPPING_NAME,
            stream_id,
            stream_epoch,
            mode,
        )
    }

    /// Creates the fixed current-session mapping used only by the explicit
    /// camera integration lab. It cannot accept a caller-controlled name.
    #[cfg(feature = "lab-support")]
    pub fn create_local_lab(
        stream_id: StreamId,
        stream_epoch: u64,
    ) -> Result<Self, CameraSharedIngressError> {
        Self::create_local_lab_for_mode(stream_id, stream_epoch, CameraMode::default())
    }

    #[cfg(feature = "lab-support")]
    pub fn create_local_lab_for_mode(
        stream_id: StreamId,
        stream_epoch: u64,
        mode: CameraMode,
    ) -> Result<Self, CameraSharedIngressError> {
        Self::create_named_mode(
            CAMERA_SHARED_INGRESS_LOCAL_LAB_MAPPING_NAME,
            stream_id,
            stream_epoch,
            mode,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    fn create_named(
        mapping_name: &str,
        stream_id: StreamId,
        stream_epoch: u64,
    ) -> Result<Self, CameraSharedIngressError> {
        Self::create_named_mode(mapping_name, stream_id, stream_epoch, CameraMode::default())
    }

    fn create_named_mode(
        mapping_name: &str,
        stream_id: StreamId,
        stream_epoch: u64,
        mode: CameraMode,
    ) -> Result<Self, CameraSharedIngressError> {
        let mapping = create_mapping(mapping_name, CAMERA_SHARED_INGRESS_SDDL)?;
        Self::initialize(mapping, stream_id, stream_epoch, mode)
    }

    /// Creates a fully initialized empty producer before the service handoff.
    pub fn reserve_for_user(
        stream_id: StreamId,
        stream_epoch: u64,
        sddl: &str,
    ) -> Result<Self, CameraSharedIngressError> {
        Self::reserve_for_user_mode(stream_id, stream_epoch, sddl, CameraMode::default())
    }

    pub fn reserve_for_user_mode(
        stream_id: StreamId,
        stream_epoch: u64,
        sddl: &str,
        mode: CameraMode,
    ) -> Result<Self, CameraSharedIngressError> {
        let mapping = create_mapping(CAMERA_SHARED_INGRESS_MAPPING_NAME, sddl)?;
        Self::initialize(mapping, stream_id, stream_epoch, mode)
    }

    /// Called only while the authenticated service holds its exclusive reservation.
    /// Never rewrites headers visible to Frame Server readers.
    pub fn open_reserved(
        stream_id: StreamId,
        stream_epoch: u64,
    ) -> Result<Self, CameraSharedIngressError> {
        Self::open_reserved_named(CAMERA_SHARED_INGRESS_MAPPING_NAME, stream_id, stream_epoch)
    }

    fn open_reserved_named(
        mapping_name: &str,
        stream_id: StreamId,
        stream_epoch: u64,
    ) -> Result<Self, CameraSharedIngressError> {
        let name = wide_null(mapping_name);
        let mapping = unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name.as_ptr()) };
        if mapping.is_null() {
            return Err(last_error("OpenFileMappingW"));
        }
        let mapped = unsafe {
            MapViewOfFile(
                mapping,
                FILE_MAP_ALL_ACCESS,
                0,
                0,
                CAMERA_SHARED_INGRESS_MAPPING_BYTES,
            )
        };
        let Some(view) = NonNull::new(mapped.Value.cast::<u8>()) else {
            let error = last_error("MapViewOfFile");
            unsafe { CloseHandle(mapping) };
            return Err(error);
        };
        // A named section is visible before its creator has finished initialization.
        let ready = unsafe { &*view.as_ptr().cast::<AtomicU32>() };
        if ready.load(Ordering::Acquire) != CAMERA_SHARED_INGRESS_MAGIC {
            unsafe {
                UnmapViewOfFile(mapped);
                CloseHandle(mapping);
            }
            return Err(CameraSharedIngressError::InvalidLayout);
        }
        let header = unsafe { &*view.as_ptr().cast::<SharedIngressHeader>() };
        let generation = header.generation;
        if !valid_header(header, stream_id, stream_epoch, generation)
            || header.published_sequence.load(Ordering::Acquire) != 0
        {
            unsafe {
                UnmapViewOfFile(mapped);
                CloseHandle(mapping);
            }
            return Err(CameraSharedIngressError::InvalidLayout);
        }
        let mode = header_mode(header).expect("validated camera mode");
        let validator = ExternalNv12FrameIngress::for_mode(stream_id, stream_epoch, 1, mode)?;
        Ok(Self {
            mapping,
            view,
            stream_id,
            stream_epoch,
            generation,
            writer_claimed: false,
            validator,
        })
    }

    fn initialize(
        mapping: HANDLE,
        stream_id: StreamId,
        stream_epoch: u64,
        mode: CameraMode,
    ) -> Result<Self, CameraSharedIngressError> {
        let validator = match ExternalNv12FrameIngress::for_mode(stream_id, stream_epoch, 1, mode) {
            Ok(validator) => validator,
            Err(error) => {
                unsafe { CloseHandle(mapping) };
                return Err(error.into());
            }
        };
        let mapped = unsafe {
            MapViewOfFile(
                mapping,
                FILE_MAP_ALL_ACCESS,
                0,
                0,
                CAMERA_SHARED_INGRESS_MAPPING_BYTES,
            )
        };
        let Some(view) = NonNull::new(mapped.Value.cast::<u8>()) else {
            let error = last_error("MapViewOfFile");
            unsafe { CloseHandle(mapping) };
            return Err(error);
        };

        let generation = mapping_generation();
        let selected = mode.spec();
        let header = SharedIngressHeader {
            magic: AtomicU32::new(0),
            version: CAMERA_SHARED_INGRESS_VERSION,
            header_bytes: CAMERA_SHARED_INGRESS_HEADER_BYTES as u16,
            total_bytes: CAMERA_SHARED_INGRESS_MAPPING_BYTES as u32,
            slot_count: CAMERA_SHARED_INGRESS_SLOT_COUNT as u32,
            slot_bytes: CAMERA_SHARED_INGRESS_SLOT_BYTES as u32,
            payload_bytes: CAMERA_SHARED_INGRESS_PAYLOAD_BYTES as u32,
            width: selected.width,
            height: selected.height,
            frame_rate_numerator: selected.frame_rate.numerator(),
            frame_rate_denominator: selected.frame_rate.denominator(),
            pixel_format: PIXEL_FORMAT_NV12,
            colorimetry: COLORIMETRY_BT709_LIMITED,
            producer_process_id: unsafe { GetCurrentProcessId() },
            writer_claim: AtomicU32::new(0),
            stream_epoch,
            generation,
            published_sequence: AtomicU64::new(0),
            produced_frames: AtomicU64::new(0),
            stream_id: *stream_id.as_uuid().as_bytes(),
            reserved: [0; 152],
        };
        // The OS zeroes new page-file mappings, including every slot stamp.
        // Leave the first atomic word untouched until all immutable fields are ready.
        unsafe {
            ptr::copy_nonoverlapping(
                (&raw const header).cast::<u8>().add(4),
                view.as_ptr().add(4),
                size_of::<SharedIngressHeader>() - 4,
            );
            (&*view.as_ptr().cast::<AtomicU32>())
                .store(CAMERA_SHARED_INGRESS_MAGIC, Ordering::Release);
        }

        Ok(Self {
            mapping,
            view,
            stream_id,
            stream_epoch,
            generation,
            writer_claimed: false,
            validator,
        })
    }

    /// Creates an isolated local mapping for cross-crate process tests.
    ///
    /// Production builds do not enable this feature, and the supplied name is
    /// restricted to the bounded CapyIO test namespace.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn create_local_test(
        mapping_name: &str,
        stream_id: StreamId,
        stream_epoch: u64,
    ) -> Result<Self, CameraSharedIngressError> {
        validate_test_mapping_name(mapping_name)?;
        Self::create_named(mapping_name, stream_id, stream_epoch)
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn create_local_test_mode(
        name: &str,
        stream: StreamId,
        epoch: u64,
        mode: CameraMode,
    ) -> Result<Self, CameraSharedIngressError> {
        validate_test_mapping_name(name)?;
        Self::create_named_mode(name, stream, epoch, mode)
    }

    pub fn publish(&mut self, frame: GeneratedVideoFrame) -> Result<u64, CameraSharedIngressError> {
        self.validator.push(frame)?;
        let frame = self
            .validator
            .pop()
            .expect("a successfully validated capacity-one ingress contains its frame");
        let header = unsafe { &*self.view.as_ptr().cast::<SharedIngressHeader>() };
        if !valid_header(header, self.stream_id, self.stream_epoch, self.generation) {
            return Err(CameraSharedIngressError::InvalidLayout);
        }
        if !self.writer_claimed {
            header
                .writer_claim
                .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| CameraSharedIngressError::AlreadyOwned)?;
            self.writer_claimed = true;
        }
        let previous = header.published_sequence.load(Ordering::Acquire);
        let publication = previous
            .checked_add(1)
            .ok_or(CameraSharedIngressError::PublicationExhausted)?;
        let index = usize::try_from(publication - 1)
            .map_err(|_| CameraSharedIngressError::InvalidLayout)?
            % CAMERA_SHARED_INGRESS_SLOT_COUNT;
        let slot = unsafe { self.view.as_ptr().add(slot_offset(index)) };
        let slot_header = unsafe { &*slot.cast::<SharedIngressSlotHeader>() };
        slot_header
            .committed_publication
            .store(0, Ordering::Relaxed);
        fence(Ordering::Release);
        slot_header
            .generation
            .store(self.generation, Ordering::Relaxed);
        slot_header
            .sequence
            .store(frame.descriptor.sequence, Ordering::Relaxed);
        slot_header
            .source_timestamp_nanos
            .store(frame.descriptor.source_timestamp_nanos, Ordering::Relaxed);
        slot_header
            .duration_nanos
            .store(frame.descriptor.duration_nanos, Ordering::Relaxed);
        slot_header
            .payload_bytes
            .store(frame.payload.len() as u32, Ordering::Relaxed);
        slot_header.flags.store(
            u32::from(frame.descriptor.flags.discontinuity),
            Ordering::Relaxed,
        );
        // Every supported packed size and each slot start is eight-byte aligned.
        let words = unsafe {
            std::slice::from_raw_parts(
                slot.add(CAMERA_SHARED_INGRESS_SLOT_HEADER_BYTES)
                    .cast::<AtomicU64>(),
                frame.payload.len() / 8,
            )
        };
        for (word, bytes) in words.iter().zip(frame.payload.chunks_exact(8)) {
            word.store(
                u64::from_ne_bytes(bytes.try_into().unwrap()),
                Ordering::Relaxed,
            );
        }
        slot_header
            .committed_publication
            .store(publication, Ordering::Release);
        header.produced_frames.fetch_add(1, Ordering::Relaxed);
        header
            .published_sequence
            .store(publication, Ordering::Release);
        Ok(publication)
    }

    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }
}

impl Drop for CameraSharedIngressProducer {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view.as_ptr().cast(),
            });
            CloseHandle(self.mapping);
        }
    }
}

pub struct CameraSharedIngressConsumer {
    mapping: HANDLE,
    view: NonNull<u8>,
    stream_id: StreamId,
    stream_epoch: u64,
    generation: u64,
    mode: CameraMode,
    last_publication: u64,
    last_frame_sequence: Option<u64>,
    last_source_timestamp_nanos: Option<u64>,
}

// SAFETY: the mapping handle and read-only view are exclusively owned by this
// value, Windows file-mapping handles/views have no thread affinity, and the
// per-reader cursor can only change through `&mut self`. The type is not `Sync`.
unsafe impl Send for CameraSharedIngressConsumer {}

impl CameraSharedIngressConsumer {
    pub fn open(stream_id: StreamId, stream_epoch: u64) -> Result<Self, CameraSharedIngressError> {
        Self::open_named(CAMERA_SHARED_INGRESS_MAPPING_NAME, stream_id, stream_epoch)
    }

    /// Opens the production mapping and adopts the stream identity/epoch that
    /// were fixed by its ACL-protected producer header.
    pub fn open_current() -> Result<Self, CameraSharedIngressError> {
        Self::open_named_current(CAMERA_SHARED_INGRESS_MAPPING_NAME)
    }

    /// Opens the fixed current-session mapping used only by the explicit
    /// camera integration lab and adopts its validated identity.
    #[cfg(feature = "lab-support")]
    pub fn open_local_lab_current() -> Result<Self, CameraSharedIngressError> {
        Self::open_named_current(CAMERA_SHARED_INGRESS_LOCAL_LAB_MAPPING_NAME)
    }

    fn open_named(
        mapping_name: &str,
        stream_id: StreamId,
        stream_epoch: u64,
    ) -> Result<Self, CameraSharedIngressError> {
        let consumer = Self::open_named_current(mapping_name)?;
        if consumer.stream_id != stream_id || consumer.stream_epoch != stream_epoch {
            return Err(CameraSharedIngressError::InvalidLayout);
        }
        Ok(consumer)
    }

    fn open_named_current(mapping_name: &str) -> Result<Self, CameraSharedIngressError> {
        let mapping_name = wide_null(mapping_name);
        let mapping = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, mapping_name.as_ptr()) };
        if mapping.is_null() {
            return Err(last_error("OpenFileMappingW"));
        }
        let mapped = unsafe {
            MapViewOfFile(
                mapping,
                FILE_MAP_READ,
                0,
                0,
                CAMERA_SHARED_INGRESS_MAPPING_BYTES,
            )
        };
        let Some(view) = NonNull::new(mapped.Value.cast::<u8>()) else {
            let error = last_error("MapViewOfFile");
            unsafe { CloseHandle(mapping) };
            return Err(error);
        };
        // A named section is visible before its creator has finished initialization.
        let ready = unsafe { &*view.as_ptr().cast::<AtomicU32>() };
        if ready.load(Ordering::Acquire) != CAMERA_SHARED_INGRESS_MAGIC {
            unsafe {
                UnmapViewOfFile(mapped);
                CloseHandle(mapping);
            }
            return Err(CameraSharedIngressError::InvalidLayout);
        }
        let header = unsafe { &*view.as_ptr().cast::<SharedIngressHeader>() };
        let stream_id = StreamId::from_uuid(uuid::Uuid::from_bytes(header.stream_id));
        let stream_epoch = header.stream_epoch;
        let generation = header.generation;
        if !valid_header(header, stream_id, stream_epoch, generation) {
            unsafe {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: view.as_ptr().cast(),
                });
                CloseHandle(mapping);
            }
            return Err(CameraSharedIngressError::InvalidLayout);
        }
        Ok(Self {
            mapping,
            view,
            stream_id,
            stream_epoch,
            generation,
            mode: header_mode(header).expect("validated camera mode"),
            last_publication: 0,
            last_frame_sequence: None,
            last_source_timestamp_nanos: None,
        })
    }

    /// Opens an isolated local mapping for cross-crate process tests.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn open_local_test(
        mapping_name: &str,
        stream_id: StreamId,
        stream_epoch: u64,
    ) -> Result<Self, CameraSharedIngressError> {
        validate_test_mapping_name(mapping_name)?;
        Self::open_named(mapping_name, stream_id, stream_epoch)
    }

    /// Opens a local test mapping and adopts the producer-bound identity.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn open_local_test_current(mapping_name: &str) -> Result<Self, CameraSharedIngressError> {
        validate_test_mapping_name(mapping_name)?;
        Self::open_named_current(mapping_name)
    }

    pub fn try_read_latest(
        &mut self,
    ) -> Result<Option<GeneratedVideoFrame>, CameraSharedIngressError> {
        let header = unsafe { &*self.view.as_ptr().cast::<SharedIngressHeader>() };
        if !valid_header(header, self.stream_id, self.stream_epoch, self.generation) {
            return Err(CameraSharedIngressError::InvalidLayout);
        }
        let publication = header.published_sequence.load(Ordering::Acquire);
        if publication == self.last_publication {
            return Ok(None);
        }
        if publication < self.last_publication {
            return Err(CameraSharedIngressError::InvalidLayout);
        }
        let index = usize::try_from(publication - 1)
            .map_err(|_| CameraSharedIngressError::InvalidLayout)?
            % CAMERA_SHARED_INGRESS_SLOT_COUNT;
        let slot = unsafe { self.view.as_ptr().add(slot_offset(index)) };
        let slot_header = unsafe { &*slot.cast::<SharedIngressSlotHeader>() };
        if slot_header.committed_publication.load(Ordering::Acquire) != publication {
            return Ok(None);
        }
        let generation = slot_header.generation.load(Ordering::Relaxed);
        let sequence = slot_header.sequence.load(Ordering::Relaxed);
        let source_timestamp_nanos = slot_header.source_timestamp_nanos.load(Ordering::Relaxed);
        let duration_nanos = slot_header.duration_nanos.load(Ordering::Relaxed);
        let payload_bytes = slot_header.payload_bytes.load(Ordering::Relaxed);
        let flags = slot_header.flags.load(Ordering::Relaxed);
        let selected = self.mode.spec();
        let length = selected.packed_frame_bytes().expect("bounded camera mode") as usize;
        let mut payload = vec![0_u8; length];
        let words = unsafe {
            std::slice::from_raw_parts(
                slot.add(CAMERA_SHARED_INGRESS_SLOT_HEADER_BYTES)
                    .cast::<AtomicU64>(),
                length / 8,
            )
        };
        for (bytes, word) in payload.chunks_exact_mut(8).zip(words) {
            bytes.copy_from_slice(&word.load(Ordering::Relaxed).to_ne_bytes());
        }
        fence(Ordering::Acquire);
        if slot_header.committed_publication.load(Ordering::Acquire) != publication {
            return Ok(None);
        }
        if generation != self.generation
            || payload_bytes as usize != length
            || flags & !FRAME_FLAG_DISCONTINUITY != 0
        {
            return Err(CameraSharedIngressError::InvalidLayout);
        }
        if self
            .last_frame_sequence
            .is_some_and(|previous| sequence <= previous)
            || self
                .last_source_timestamp_nanos
                .is_some_and(|previous| source_timestamp_nanos <= previous)
        {
            return Err(CameraSharedIngressError::InvalidLayout);
        }
        let skipped = self.last_publication != 0 && publication > self.last_publication + 1;
        let frame = GeneratedVideoFrame {
            descriptor: VideoFrameDescriptor {
                stream_id: self.stream_id,
                stream_epoch: self.stream_epoch,
                sequence,
                source_timestamp_nanos,
                duration_nanos,
                payload_bytes: u64::from(payload_bytes),
                flags: VideoFrameFlags {
                    discontinuity: flags & FRAME_FLAG_DISCONTINUITY != 0 || skipped,
                    end_of_stream: false,
                },
            },
            payload,
        };
        frame
            .validate(&selected)
            .map_err(ExternalNv12FrameIngressError::from)?;
        self.last_publication = publication;
        self.last_frame_sequence = Some(sequence);
        self.last_source_timestamp_nanos = Some(source_timestamp_nanos);
        Ok(Some(frame))
    }

    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub const fn mode(&self) -> CameraMode {
        self.mode
    }

    pub const fn stream_id(&self) -> StreamId {
        self.stream_id
    }

    #[must_use]
    pub const fn stream_epoch(&self) -> u64 {
        self.stream_epoch
    }
}

impl Drop for CameraSharedIngressConsumer {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view.as_ptr().cast(),
            });
            CloseHandle(self.mapping);
        }
    }
}

#[derive(Debug)]
pub enum CameraSharedIngressError {
    Service(String),
    AlreadyOwned,
    InvalidMappingName,
    InvalidLayout,
    PublicationExhausted,
    Windows { operation: &'static str, code: u32 },
    Frame(ExternalNv12FrameIngressError),
}

impl fmt::Display for CameraSharedIngressError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Service(message) => formatter.write_str(message),
            Self::AlreadyOwned => {
                formatter.write_str("the camera ingress mapping already has an owner")
            }
            Self::InvalidMappingName => {
                formatter.write_str("the camera ingress mapping name is outside the test namespace")
            }
            Self::InvalidLayout => {
                formatter.write_str("the camera ingress mapping has an invalid bounded layout")
            }
            Self::PublicationExhausted => {
                formatter.write_str("the camera ingress publication sequence is exhausted")
            }
            Self::Windows { operation, code } => {
                write!(formatter, "Windows {operation} failed with error {code}")
            }
            Self::Frame(error) => error.fmt(formatter),
        }
    }
}

impl Error for CameraSharedIngressError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Frame(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ExternalNv12FrameIngressError> for CameraSharedIngressError {
    fn from(value: ExternalNv12FrameIngressError) -> Self {
        Self::Frame(value)
    }
}

fn header_mode(header: &SharedIngressHeader) -> Option<CameraMode> {
    CameraMode::from_dimensions(header.width, header.height, header.frame_rate_numerator)
}

fn valid_header(
    header: &SharedIngressHeader,
    stream_id: StreamId,
    stream_epoch: u64,
    generation: u64,
) -> bool {
    header.magic.load(Ordering::Acquire) == CAMERA_SHARED_INGRESS_MAGIC
        && header.version == CAMERA_SHARED_INGRESS_VERSION
        && usize::from(header.header_bytes) == CAMERA_SHARED_INGRESS_HEADER_BYTES
        && header.total_bytes as usize == CAMERA_SHARED_INGRESS_MAPPING_BYTES
        && header.slot_count as usize == CAMERA_SHARED_INGRESS_SLOT_COUNT
        && header.slot_bytes as usize == CAMERA_SHARED_INGRESS_SLOT_BYTES
        && header.payload_bytes as usize == CAMERA_SHARED_INGRESS_PAYLOAD_BYTES
        && header_mode(header).is_some()
        && header.frame_rate_denominator == 1
        && header.pixel_format == PIXEL_FORMAT_NV12
        && header.colorimetry == COLORIMETRY_BT709_LIMITED
        && header.producer_process_id != 0
        && stream_epoch != 0
        && header.stream_epoch == stream_epoch
        && header.generation == generation
        && generation != 0
        && header.stream_id == *stream_id.as_uuid().as_bytes()
        && header.reserved.iter().all(|byte| *byte == 0)
}

const fn slot_offset(index: usize) -> usize {
    CAMERA_SHARED_INGRESS_HEADER_BYTES + index * CAMERA_SHARED_INGRESS_SLOT_BYTES
}

fn mapping_generation() -> u64 {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let process = u64::from(unsafe { GetCurrentProcessId() });
    let generation = time ^ process.rotate_left(32);
    generation.max(1)
}

fn last_error(operation: &'static str) -> CameraSharedIngressError {
    let code = io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or_default() as u32;
    CameraSharedIngressError::Windows { operation, code }
}

fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

#[cfg(feature = "test-support")]
fn validate_test_mapping_name(mapping_name: &str) -> Result<(), CameraSharedIngressError> {
    let valid = mapping_name.starts_with(TEST_MAPPING_PREFIX)
        && mapping_name.encode_utf16().count() <= MAX_TEST_MAPPING_NAME_UTF16
        && !mapping_name
            .chars()
            .any(|character| character == '\0' || character.is_control());
    if valid {
        Ok(())
    } else {
        Err(CameraSharedIngressError::InvalidMappingName)
    }
}

#[cfg(test)]
mod tests {
    use std::{process::Command, str::FromStr, sync::atomic::AtomicU32};

    use capyio_windows_camera::DeterministicNv12Source;

    use super::*;

    const TEST_STREAM: &str = "00000000-0000-4000-8000-00000000c015";
    const CHILD_FLAG: &str = "CAPYIO_CAMERA_SHARED_INGRESS_CHILD";
    const CHILD_MAPPING: &str = "CAPYIO_CAMERA_SHARED_INGRESS_TEST_MAPPING";
    static TEST_NAME_SEQUENCE: AtomicU32 = AtomicU32::new(0);

    fn test_stream_id() -> StreamId {
        StreamId::from_str(TEST_STREAM).expect("fixed stream id")
    }

    fn test_mapping_name(label: &str) -> String {
        let sequence = TEST_NAME_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        format!(
            "Local\\CapyIO.CameraIngress.v2.test.{}.{}.{}",
            unsafe { GetCurrentProcessId() },
            label,
            sequence
        )
    }

    fn source() -> DeterministicNv12Source {
        DeterministicNv12Source::new(test_stream_id(), 23, 9_000_000_000).expect("valid source")
    }

    #[test]
    fn reserved_handoff_preserves_header_and_mapping_lifetime() {
        let name = format!(
            "Local\\CapyIO.CameraIngress.v2.test.{}",
            uuid::Uuid::new_v4()
        );
        let reservation =
            CameraSharedIngressProducer::create_named(&name, test_stream_id(), 23).unwrap();
        let generation = reservation.generation;
        let producer =
            CameraSharedIngressProducer::open_reserved_named(&name, test_stream_id(), 23).unwrap();
        assert_eq!(producer.generation, generation);
        drop(reservation);
        let reader = CameraSharedIngressConsumer::open_named(&name, test_stream_id(), 23).unwrap();
        assert_eq!(reader.generation, generation);
        assert!(
            CameraSharedIngressProducer::open_reserved_named(&name, test_stream_id(), 24).is_err()
        );
        drop(reader);
        drop(producer);
        assert!(CameraSharedIngressProducer::create_named(&name, test_stream_id(), 24).is_ok());
    }

    #[test]
    fn layout_is_fixed_and_only_one_producer_can_own_a_name() {
        assert_eq!(size_of::<SharedIngressHeader>(), 256);
        assert_eq!(size_of::<SharedIngressSlotHeader>(), 64);
        assert_eq!(CAMERA_SHARED_INGRESS_SLOT_BYTES, 3_110_464);
        assert_eq!(CAMERA_SHARED_INGRESS_MAPPING_BYTES, 12_442_112);
        assert_eq!(
            CAMERA_SHARED_INGRESS_SDDL,
            "D:P(A;;GA;;;SY)(A;;GR;;;LS)(A;;GR;;;AC)(A;;GA;;;BA)(A;;GA;;;OW)S:(ML;;NW;;;LW)"
        );

        let name = test_mapping_name("owner");
        let producer = CameraSharedIngressProducer::create_named(&name, test_stream_id(), 23)
            .expect("first owner");
        assert!(matches!(
            CameraSharedIngressProducer::create_named(&name, test_stream_id(), 23),
            Err(CameraSharedIngressError::AlreadyOwned)
        ));
        drop(producer);
        CameraSharedIngressProducer::create_named(&name, test_stream_id(), 23)
            .expect("mapping disappears with its final handle");
    }

    #[test]
    fn independent_readers_take_the_latest_stable_frame_and_mark_skips() {
        let name = test_mapping_name("readers");
        let mut producer =
            CameraSharedIngressProducer::create_named(&name, test_stream_id(), 23).unwrap();
        let mut first =
            CameraSharedIngressConsumer::open_named(&name, test_stream_id(), 23).unwrap();
        let mut second =
            CameraSharedIngressConsumer::open_named(&name, test_stream_id(), 23).unwrap();
        let mut source = source();

        let frame = source.next_frame().unwrap();
        producer.publish(frame.clone()).unwrap();
        assert_eq!(first.try_read_latest().unwrap(), Some(frame.clone()));
        assert_eq!(second.try_read_latest().unwrap(), Some(frame));
        assert!(first.try_read_latest().unwrap().is_none());

        producer.publish(source.next_frame().unwrap()).unwrap();
        let newest = source.next_frame().unwrap();
        producer.publish(newest.clone()).unwrap();
        let mut observed = first.try_read_latest().unwrap().unwrap();
        assert_eq!(observed.payload, newest.payload);
        assert_eq!(observed.descriptor.sequence, newest.descriptor.sequence);
        assert!(observed.descriptor.flags.discontinuity);
        observed.descriptor.flags.discontinuity = false;
        assert_eq!(observed, newest);
    }

    #[test]
    fn three_1080p_readers_follow_independent_cursors() {
        use std::{
            sync::{Arc, Barrier},
            thread,
            time::{Duration, Instant},
        };

        let name = test_mapping_name("1080p60");
        let mode = CameraMode::Hd1080p60;
        let mut producer =
            CameraSharedIngressProducer::create_named_mode(&name, test_stream_id(), 23, mode)
                .unwrap();
        let ready = Arc::new(Barrier::new(4));
        thread::scope(|scope| {
            let readers: Vec<_> = [60, 30, 15]
                .into_iter()
                .map(|fps| {
                    let name = &name;
                    let ready = ready.clone();
                    scope.spawn(move || {
                        let mut reader =
                            CameraSharedIngressConsumer::open_named_current(name).unwrap();
                        assert_eq!(reader.mode(), mode);
                        ready.wait();
                        let end = Instant::now() + Duration::from_secs(12);
                        let mut observed = 0;
                        let mut previous = None;
                        let mut next_tick = Instant::now();
                        while Instant::now() < end {
                            if let Some(frame) = reader.try_read_latest().unwrap() {
                                let n = frame.descriptor.sequence;
                                assert!(previous.is_none_or(|last| n > last));
                                assert_eq!(frame.payload.len(), 3_110_400);
                                assert!(
                                    frame.payload.iter().all(|&b| b == n as u8),
                                    "torn frame {n}"
                                );
                                previous = Some(n);
                                observed += 1;
                                if n == 59 {
                                    break;
                                }
                            }
                            next_tick += Duration::from_secs_f64(1.0 / f64::from(fps));
                            thread::sleep(next_tick.saturating_duration_since(Instant::now()));
                        }
                        assert_eq!(previous, Some(59));
                        assert!(observed >= 3, "reader {fps} starved");
                        observed
                    })
                })
                .collect();
            ready.wait();
            let start = Instant::now();
            let mut template = DeterministicNv12Source::for_mode(test_stream_id(), 23, 0, 0, mode)
                .unwrap()
                .next_frame()
                .unwrap();
            for sequence in 0..60 {
                let deadline = start + Duration::from_nanos(sequence * 1_000_000_000 / 60);
                thread::sleep(deadline.saturating_duration_since(Instant::now()));
                template.descriptor.sequence = sequence;
                template.descriptor.source_timestamp_nanos = sequence * 1_000_000_000 / 60;
                template.payload.fill(sequence as u8);
                producer.publish(template.clone()).unwrap();
            }
            for (rate, reader) in [60, 30, 15].into_iter().zip(readers) {
                println!(
                    "{rate} fps reader observed {} complete frames",
                    reader.join().unwrap()
                );
            }
        });
    }

    #[test]
    fn simultaneous_processes_read_the_1080p_broadcast_at_mixed_rates() {
        use std::io::{BufRead, BufReader};
        use std::process::Stdio;
        use std::time::{Duration, Instant};
        let name = test_mapping_name("broadcast");
        let mode = CameraMode::Hd1080p60;
        let mut producer =
            CameraSharedIngressProducer::create_named_mode(&name, test_stream_id(), 23, mode)
                .unwrap();
        let mut children = Vec::new();
        for fps in [60, 30, 15] {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::broadcast_reader_process", "--nocapture"])
                .env(CHILD_MAPPING, &name)
                .env("CAPYIO_CAMERA_TEST_READER_FPS", fps.to_string())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stdout = BufReader::new(child.stdout.take().unwrap());
            let mut line = String::new();
            loop {
                line.clear();
                assert!(
                    stdout.read_line(&mut line).unwrap() > 0,
                    "child exited before opening view"
                );
                if line.contains("reader is ready") {
                    break;
                }
            }
            children.push((child, stdout));
        }
        let mut source =
            DeterministicNv12Source::for_mode(test_stream_id(), 23, 0, 0, mode).unwrap();
        let start = Instant::now();
        for n in 0..60u64 {
            std::thread::sleep(
                (start + Duration::from_nanos(n * 1_000_000_000 / 60))
                    .saturating_duration_since(Instant::now()),
            );
            let mut frame = source.next_frame().unwrap();
            frame.payload.fill(n as u8);
            producer.publish(frame).unwrap();
        }
        for (mut child, stdout) in children {
            for line in stdout.lines().map_while(Result::ok) {
                if line.contains("complete publications") {
                    println!("{line}");
                }
            }
            assert!(child.wait().unwrap().success());
        }
    }

    #[test]
    fn broadcast_reader_process() {
        use std::time::{Duration, Instant};
        let Ok(rate) = std::env::var("CAPYIO_CAMERA_TEST_READER_FPS") else {
            return;
        };
        let fps: u64 = rate.parse().unwrap();
        assert!([15, 30, 60].contains(&fps));
        let mut reader =
            CameraSharedIngressConsumer::open_named_current(&std::env::var(CHILD_MAPPING).unwrap())
                .unwrap();
        println!("reader is ready");
        let mut tick = Instant::now();
        let deadline = tick + Duration::from_secs(15);
        let mut previous = None;
        let mut count = 0;
        while Instant::now() < deadline {
            if let Some(frame) = reader.try_read_latest().unwrap() {
                let n = frame.descriptor.sequence;
                assert!(previous.is_none_or(|last| n > last));
                assert_eq!(frame.payload.len(), 3_110_400);
                assert!(frame.payload.iter().all(|b| *b == n as u8));
                previous = Some(n);
                count += 1;
                if n == 59 {
                    break;
                }
            }
            tick += Duration::from_nanos(1_000_000_000 / fps);
            std::thread::sleep(tick.saturating_duration_since(Instant::now()));
        }
        assert_eq!(previous, Some(59));
        assert!(count >= 3);
        println!("{fps} Hz process observed {count} complete publications");
    }

    #[test]
    fn separate_process_opens_read_only_mapping_and_reads_owned_payload() {
        let name = test_mapping_name("process");
        let mut producer =
            CameraSharedIngressProducer::create_named(&name, test_stream_id(), 23).unwrap();
        let mut frame = source().next_frame().unwrap();
        frame.payload[0] = 77;
        producer.publish(frame).unwrap();

        let status = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "tests::cross_process_consumer_child",
                "--nocapture",
            ])
            .env(CHILD_FLAG, "1")
            .env(CHILD_MAPPING, &name)
            .status()
            .expect("spawn child consumer");
        assert!(status.success());
    }

    #[test]
    fn cross_process_consumer_child() {
        if std::env::var_os(CHILD_FLAG).as_deref() != Some(std::ffi::OsStr::new("1")) {
            return;
        }
        let name = std::env::var(CHILD_MAPPING).expect("parent mapping name");
        let mut consumer =
            CameraSharedIngressConsumer::open_named(&name, test_stream_id(), 23).unwrap();
        let frame = consumer.try_read_latest().unwrap().unwrap();
        assert_eq!(frame.descriptor.sequence, 0);
        assert_eq!(frame.payload[0], 77);
    }
}
