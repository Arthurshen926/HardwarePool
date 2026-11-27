//! Resolve installed worker images once from the administrator's package receipt.
use crate::{AudioRouteDirection, AudioRouteStart};
use capyio_native_audio_lan::{NativeLanRouteBinding, NativeSpeakerSupervisorStatus};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

pub(crate) struct NativeAudioWorkers {
    speaker: PathBuf,
    microphone: PathBuf,
}
impl NativeAudioWorkers {
    pub(crate) fn installed() -> Result<Self, String> {
        // SCM selects the service image. The installer verifies these fixed siblings
        // in its administrator-owned version directory before registering the service.
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let dir = exe
            .parent()
            .ok_or("missing broker installation directory")?;
        let program_files = std::env::var_os("ProgramW6432")
            .or_else(|| std::env::var_os("ProgramFiles"))
            .ok_or("missing system installation root")?;
        let root = PathBuf::from(program_files).join("CapyIO");
        // Both the unified installer and the controlled-lab staging tool provision
        // a version subdirectory under this administrator-controlled root.
        if dir.parent() != Some(root.as_path())
            || [dir, root.as_path()].iter().any(|p| {
                p.symlink_metadata().map_or(true, |m| {
                    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                })
            })
        {
            return Err("audio broker requires a protected CapyIO installation directory".into());
        }
        Self::from_receipt(dir)
    }

    fn from_receipt(dir: &Path) -> Result<Self, String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Receipt {
            schema_version: u32,
            artifacts: Vec<Artifact>,
        }
        let path = ordinary_file(dir, "windows-installation.json")?;
        let mut bytes = Vec::new();
        const LIMIT: u64 = 1024 * 1024;
        std::fs::File::open(path)
            .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut bytes))
            .map_err(|_| "read audio installation receipt")?;
        if bytes.len() as u64 > LIMIT {
            return Err("audio installation receipt too large".into());
        }
        let receipt: Receipt =
            serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
                .map_err(|_| "invalid audio installation receipt")?;
        if receipt.schema_version != 1 {
            return Err("unsupported audio installation receipt".into());
        }
        Ok(Self {
            speaker: verified_image(dir, "capyio-native-virtual-speaker.exe", &receipt.artifacts)?,
            microphone: verified_image(
                dir,
                "capyio-native-virtual-microphone.exe",
                &receipt.artifacts,
            )?,
        })
    }

    #[cfg(test)]
    pub(crate) fn test_fixture() -> Self {
        Self {
            speaker: "unused-render".into(),
            microphone: "unused-capture".into(),
        }
    }

    pub(crate) fn launch(
        &self,
        spec: &AudioRouteStart,
        binding: &NativeLanRouteBinding,
        now_ms: u64,
        media: Option<std::fs::File>,
    ) -> Result<Box<dyn Worker>, String> {
        use capyio_native_audio_lan::{NativeMicrophoneSupervisor, NativeSpeakerSupervisor};
        match spec.direction {
            AudioRouteDirection::Speaker => {
                let mut child = NativeSpeakerSupervisor::new(
                    &self.speaker,
                    spec.local,
                    spec.peer,
                    Default::default(),
                )
                .map_err(|e| e.to_string())?;
                if let Some(file) = media {
                    child.inherit_media(file);
                }
                child
                    .start_route(binding, &spec.route, &spec.session, now_ms)
                    .map_err(|_| "CAPY.AUDIO_ROUTE.START_FAILED")?;
                Ok(Box::new(child))
            }
            AudioRouteDirection::Microphone => {
                let mut child = NativeMicrophoneSupervisor::new(
                    &self.microphone,
                    spec.local,
                    spec.peer,
                    Default::default(),
                )
                .map_err(|e| e.to_string())?;
                if let Some(file) = media {
                    child.inherit_media(file);
                }
                child
                    .start_route(binding, &spec.route, &spec.session, now_ms)
                    .map_err(|_| "CAPY.AUDIO_ROUTE.START_FAILED")?;
                Ok(Box::new(child))
            }
        }
    }
}
fn ordinary_file(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let path = dir.join(name);
    let meta = path
        .symlink_metadata()
        .map_err(|_| format!("missing installed audio worker {name}"))?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!("invalid installed audio worker {name}"));
    }
    Ok(path)
}

#[derive(Deserialize)]
struct Artifact {
    file: String,
    sha256: String,
}

fn verified_image(dir: &Path, name: &str, artifacts: &[Artifact]) -> Result<PathBuf, String> {
    let mut entries = artifacts
        .iter()
        .filter(|entry| entry.file.eq_ignore_ascii_case(name));
    let expected = &entries
        .next()
        .ok_or_else(|| format!("audio installation receipt omits {name}"))?
        .sha256;
    if entries.next().is_some() {
        return Err(format!("duplicate audio worker in receipt: {name}"));
    }
    let path = ordinary_file(dir, name)?;
    let mut image = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    let mut digest = Sha256::new();
    std::io::copy(&mut image, &mut digest).map_err(|e| e.to_string())?;
    if !expected.eq_ignore_ascii_case(&format!("{:x}", digest.finalize())) {
        return Err(format!("installed audio worker digest mismatch: {name}"));
    }
    Ok(path)
}

pub(crate) trait Worker: Send {
    fn ready(&mut self) -> Result<bool, String>;
    fn stop(&mut self) -> Result<(), String>;
}
impl Worker for capyio_native_audio_lan::NativeMicrophoneSupervisor {
    fn ready(&mut self) -> Result<bool, String> {
        self.status()
            .map(|s| matches!(s, NativeSpeakerSupervisorStatus::Running { .. }))
            .map_err(|_| "CAPY.AUDIO_ROUTE.STATUS_FAILED".into())
    }
    fn stop(&mut self) -> Result<(), String> {
        self.stop()
            .map_err(|_| "CAPY.AUDIO_ROUTE.STOP_FAILED".into())
    }
}
impl Worker for capyio_native_audio_lan::NativeSpeakerSupervisor {
    fn ready(&mut self) -> Result<bool, String> {
        self.status()
            .map(|s| matches!(s, NativeSpeakerSupervisorStatus::Running { .. }))
            .map_err(|_| "CAPY.AUDIO_ROUTE.STATUS_FAILED".into())
    }
    fn stop(&mut self) -> Result<(), String> {
        self.stop()
            .map_err(|_| "CAPY.AUDIO_ROUTE.STOP_FAILED".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installed_workers_require_a_unique_matching_digest_for_each_fixed_name() {
        let dir = std::env::temp_dir().join(format!(
            "capyio-worker-receipt-{}",
            capyio_core::RouteId::new()
        ));
        std::fs::create_dir(&dir).unwrap();
        let speaker = "capyio-native-virtual-speaker.exe";
        let microphone = "capyio-native-virtual-microphone.exe";
        let payload = b"inert worker fixture";
        let hash = format!("{:x}", Sha256::digest(payload));
        let entry = |file: &str| serde_json::json!({"file":file,"sha256":hash});
        for file in [speaker, microphone] {
            std::fs::write(dir.join(file), payload).unwrap();
        }
        let receipt = dir.join("windows-installation.json");
        let save = |files: Vec<serde_json::Value>| {
            std::fs::write(
                &receipt,
                serde_json::to_vec(&serde_json::json!({"schemaVersion":1,"artifacts":files}))
                    .unwrap(),
            )
            .unwrap()
        };
        save(vec![entry(speaker)]);
        assert!(NativeAudioWorkers::from_receipt(&dir).is_err());
        save(vec![entry(speaker), entry(microphone), entry(speaker)]);
        assert!(NativeAudioWorkers::from_receipt(&dir).is_err());
        save(vec![entry(speaker), entry(microphone)]);
        assert!(NativeAudioWorkers::from_receipt(&dir).is_ok());
        std::fs::write(dir.join(speaker), b"changed").unwrap();
        assert!(NativeAudioWorkers::from_receipt(&dir).is_err());
        for file in [speaker, microphone, "windows-installation.json"] {
            std::fs::remove_file(dir.join(file)).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }
}
