package io.capyio.camera.lab;

import android.Manifest;
import android.content.Context;
import android.content.pm.PackageManager;
import android.graphics.SurfaceTexture;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.CaptureResult;
import android.hardware.camera2.TotalCaptureResult;
import android.hardware.camera2.params.OutputConfiguration;
import android.hardware.camera2.params.SessionConfiguration;
import android.media.MediaCodec;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.SystemClock;
import android.util.Size;
import android.view.Surface;
import android.view.TextureView;
import io.capyio.camera.contract.AvcEncoderConfig;
import io.capyio.camera.contract.AvcQualityPreset;
import io.capyio.camera.contract.CameraFacingPolicy;
import io.capyio.camera.contract.CameraProgressWatchdog;
import io.capyio.camera.contract.CameraSourceSelection;
import io.capyio.camera.contract.CameraTransportEndpoint;
import io.capyio.camera.contract.EncodedAvcAccessUnit;
import io.capyio.camera.contract.FrameObservation;
import java.io.IOException;
import java.util.ArrayList;
import android.util.Range;
import java.util.List;
import java.util.Objects;
import java.util.concurrent.Executor;

/** Owns one Camera2 device and one MediaCodec AVC input Surface, with an optional preview. */
final class Camera2Session implements AutoCloseable {
    interface Listener {
        void onStarted(Size size, FrameObservation.LensFacing facing, String sourceKey);

        void onFrame(FrameObservation observation);

        void onEncodedAccessUnit(EncodedAvcAccessUnit unit, long droppedAccessUnits);

        void onEncoderStatus(String codecName, int requestedLatencyFrames, int actualLatencyFrames);

        void onTransportStatus(String state, long sentAccessUnits, long droppedAccessUnits);

        void onError(String reason);

        void onClosed();
    }

    private Range<Integer> captureFpsRange;

    private final Context context;
    private final TextureView preview;
    private final Listener listener;
    private final FrameObservation.LensFacing preferredFacing;
    private final CameraSourceSelection preferredSource;
    private final AvcQualityPreset qualityPreset;
    private final CameraTransportEndpoint transportEndpoint;
    private final Object lock = new Object();

    private HandlerThread cameraThread;
    private Handler cameraHandler;
    private CameraDevice cameraDevice;
    private CameraFrameNormalizer normalizer;
    private String activeId;
    private Lens previousLens;
    private Range<Integer> previousFps;
    private long deviceGeneration;
    private boolean torch, focusLock, exposureLock;
    private int zoomMilli = 1000;
    private CaptureRequest.Builder repeating;
    private java.util.function.BiConsumer<Boolean,Integer> pendingLens;

    private CameraCaptureSession captureSession;
    private MediaCodecSurfaceEncoder encoder;
    private LoopbackAvcSender sender;
    private Surface previewSurface;
    private Size captureSize;
    private Size previousCaptureSize;
    private boolean closed;
    private boolean closeNotified;
    private long sequence;
    private int sensorOrientationDegrees;
    private FrameObservation.LensFacing lensFacing = FrameObservation.LensFacing.UNKNOWN;
    private String sourceKey = "unknown";
    private Float targetZoomRatio;
    private int lastReportedLatencyFrames = Integer.MIN_VALUE;
    private long lastEncodedProgressMillis = -1;
    private boolean progressFailureReported;
    private final Runnable progressWatchdog = this::checkProgressWatchdog;
    private CameraRouteBinding routeBinding;

    void bindRoute(CameraRouteBinding binding) {
        if (cameraThread != null) throw new IllegalStateException("camera already started");
        routeBinding = binding;
    }

    Camera2Session(
            Context context,
            TextureView preview,
            FrameObservation.LensFacing preferredFacing,
            CameraSourceSelection preferredSource,
            AvcQualityPreset qualityPreset,
            CameraTransportEndpoint transportEndpoint,
            Listener listener) {
        this.context = Objects.requireNonNull(context, "context");
        this.preview = preview;
        this.preferredFacing = Objects.requireNonNull(preferredFacing, "preferredFacing");
        this.preferredSource = preferredSource;
        this.qualityPreset = Objects.requireNonNull(qualityPreset, "qualityPreset");
        this.transportEndpoint = Objects.requireNonNull(transportEndpoint, "transportEndpoint");
        this.listener = Objects.requireNonNull(listener, "listener");
    }

    Camera2Session(
            Context context,
            FrameObservation.LensFacing preferredFacing,
            CameraSourceSelection preferredSource,
            AvcQualityPreset qualityPreset,
            CameraTransportEndpoint transportEndpoint,
            Listener listener) {
        this(
                context,
                null,
                preferredFacing,
                preferredSource,
                qualityPreset,
                transportEndpoint,
                listener);
    }

    void start() {
        synchronized (lock) {
            if (cameraThread != null) {
                throw new IllegalStateException("camera session already started");
            }
            cameraThread = new HandlerThread("CapyIO-Camera2");
            cameraThread.start();
            cameraHandler = new Handler(cameraThread.getLooper());
        }

        try {
            openSelectedCamera();
        } catch (CameraAccessException | IOException | RuntimeException error) {
            fail("Unable to open Camera2: " + error.getClass().getSimpleName());
        }
    }

    private void openSelectedCamera() throws CameraAccessException, IOException {
        if (context.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            fail("Camera permission is not granted");
            return;
        }

        CameraManager manager = context.getSystemService(CameraManager.class);
        Selection selection = selectCamera(manager, preferredFacing, preferredSource);
        activeId = selection.cameraId();
        sensorOrientationDegrees = selection.sensorOrientationDegrees();
        lensFacing = selection.lensFacing();
        sourceKey = selection.sourceKey();
        targetZoomRatio = selection.targetZoomRatio();
        captureFpsRange = selection.fpsRange();

        TextureView currentPreview = preview;
        if (currentPreview != null) {
            SurfaceTexture texture = currentPreview.getSurfaceTexture();
            if (texture == null) {
                fail("Preview surface is unavailable");
                return;
            }
            texture.setDefaultBufferSize(selection.size().getWidth(), selection.size().getHeight());
            previewSurface = new Surface(texture);
        }
        captureSize = selection.size();
        AvcEncoderConfig encoderConfig =
                configForSize(selection.size(), captureFpsRange.getUpper(), qualityPreset, 0,
                        routeBinding != null && routeBinding.hevc && MediaCodecSurfaceEncoder.hardwareEncoder(
                                selection.size().getWidth(), selection.size().getHeight(), captureFpsRange.getUpper(), true) != null);
        LoopbackAvcSender createdSender = new LoopbackAvcSender(
                transportEndpoint,
                encoderConfig,
                listener::onTransportStatus, routeBinding);
        createdSender.start();
        MediaCodecSurfaceEncoder createdEncoder = new MediaCodecSurfaceEncoder(encoderConfig);
        try {
            createdEncoder.start();
            normalizer = new CameraFrameNormalizer(createdEncoder.inputSurface(), selection.size().getWidth(), selection.size().getHeight(), sensorOrientationDegrees);
        } catch (IOException | RuntimeException error) {
            createdSender.close();
            createdEncoder.close();
            throw error;
        }
        synchronized (lock) {
            if (closed) {
                normalizer.close();
                createdEncoder.close();
                createdSender.close();
                return;
            }
            encoder = createdEncoder;
            sender = createdSender;
        }

        openDevice(manager);
    }

    @android.annotation.SuppressLint("MissingPermission")
    private void openDevice(CameraManager manager) throws CameraAccessException {
        long attempt = ++deviceGeneration;
        manager.openCamera(activeId, executor(), new CameraDevice.StateCallback() {
        @Override
        public void onOpened(CameraDevice device) {
            synchronized (lock) {
                if (closed || attempt != deviceGeneration) {
                    device.close();
                    return;
                }
                cameraDevice = device;
            }
            configureSession(device);
        }

        @Override
        public void onDisconnected(CameraDevice device) {
            device.close();
            if (attempt == deviceGeneration && !closed) recoverLens("Camera2 device disconnected");
        }

        @Override
        public void onError(CameraDevice device, int error) {
            device.close();
            if (attempt == deviceGeneration && !closed) recoverLens("Camera2 device error " + error);
        }
    });
    }

    private void recoverLens(String reason) {
        if (previousCaptureSize != null && cameraDevice != null) {
            captureSize = previousCaptureSize;
            previousCaptureSize = null;
            if (pendingLens != null) { pendingLens.accept(false, 1000); pendingLens = null; }
            normalizer.setCaptureSize(captureSize.getWidth(), captureSize.getHeight());
            configureSession(cameraDevice);
            return;
        }
        Lens fallback = previousLens;
        previousLens = null;
        if (fallback == null) { fail(reason); return; }
        ++deviceGeneration;
        if (pendingLens != null) { pendingLens.accept(false, 1000); pendingLens = null; }
        if (captureSession != null) { captureSession.close(); captureSession = null; }
        if (cameraDevice != null) { cameraDevice.close(); cameraDevice = null; }
        activeId = fallback.logical();
        targetZoomRatio = fallback.zoom();
        sensorOrientationDegrees = fallback.orientation();
        normalizer.setOrientation(sensorOrientationDegrees);
        captureFpsRange = previousFps;
        sourceKey = activeId;
        CameraManager manager = context.getSystemService(CameraManager.class);
        try {
            lensFacing = mapFacing(manager.getCameraCharacteristics(activeId).get(CameraCharacteristics.LENS_FACING));
            openDevice(manager);
        } catch (CameraAccessException | RuntimeException error) {
            fail(reason + ": original camera unavailable");
        }
    }

    private void configureSession(CameraDevice device) {
        MediaCodecSurfaceEncoder currentEncoder;
        Surface display;
        synchronized (lock) {
            currentEncoder = encoder;
            display = previewSurface;
            if (closed || currentEncoder == null) {
                return;
            }
        }

        try {
            Surface encoded = normalizer.input();
            List<OutputConfiguration> outputs = new ArrayList<>(2);
            OutputConfiguration encoderOutput = new OutputConfiguration(encoded);
            if (display != null) {
                OutputConfiguration previewOutput = new OutputConfiguration(display);
                outputs.add(previewOutput);
            }
            outputs.add(encoderOutput);
            SessionConfiguration configuration = new SessionConfiguration(
                    SessionConfiguration.SESSION_REGULAR,
                    outputs,
                    executor(),
                    sessionCallback);
            device.createCaptureSession(configuration);
        } catch (CameraAccessException | RuntimeException error) {
            recoverLens("Unable to configure Camera2: " + error.getClass().getSimpleName());
        }
    }

    private final CameraCaptureSession.StateCallback sessionCallback =
            new CameraCaptureSession.StateCallback() {
                @Override
                public void onConfigured(CameraCaptureSession session) {
                    CameraDevice device;
                    MediaCodecSurfaceEncoder currentEncoder;
                    Surface display;
                    Size size;
                    synchronized (lock) {
                        if (closed || session.getDevice() != cameraDevice) {
                            session.close();
                            return;
                        }
                        captureSession = session;
                        device = cameraDevice;
                        currentEncoder = encoder;
                        display = previewSurface;
                        size = captureSize;
                    }
                    if (device == null || currentEncoder == null || size == null) {
                        fail("Camera2 resources disappeared during configuration");
                        return;
                    }

                    try {
                        Surface encoded = normalizer.input();
                        CaptureRequest.Builder request =
                                device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD);
                        if (display != null) {
                            request.addTarget(display);
                        }
                        request.addTarget(encoded);
                        request.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, captureFpsRange);
                        Float selectedZoomRatio = targetZoomRatio;
                        if (selectedZoomRatio != null && Build.VERSION.SDK_INT >= 30) {
                            request.set(CaptureRequest.CONTROL_ZOOM_RATIO, selectedZoomRatio);
                        }
                        repeating = request;
                        applyRepeating();
                        synchronized (lock) {
                            lastEncodedProgressMillis = SystemClock.elapsedRealtime();
                        }
                        scheduleProgressWatchdog();
                        listener.onStarted(size, lensFacing, sourceKey);
                    } catch (CameraAccessException | RuntimeException error) {
                        recoverLens("Unable to start Camera2 stream: " + error.getClass().getSimpleName());
                    }
                }

                @Override
                public void onConfigureFailed(CameraCaptureSession session) {
                    session.close();
                    if (session.getDevice() == cameraDevice && !closed) recoverLens("Camera2 session configuration failed");
                }
            };

    void control(String stream, long epoch, int kind, int value, java.util.function.BiConsumer<Boolean,Integer> reply) {
        Handler handler;
        synchronized (lock) {handler = cameraHandler;}
        if (handler == null || !handler.post(() -> {
            int max = 1000;
            try {
                if (closed || cameraDevice == null || repeating == null || captureSession == null ||
                        routeBinding == null || !routeBinding.isLive() || epoch != routeBinding.epoch() ||
                        !stream.equals(routeBinding.streamId().toString())) {
                    reply.accept(false,max); return;
                }
                max = maximumZoom();
                CameraManager manager = context.getSystemService(CameraManager.class);
                CameraCharacteristics info = manager.getCameraCharacteristics(activeId);
                switch(kind) {
                    case 1 -> { if (switchLens(manager, value, reply)) return; }
                    case 2 -> normalizer.rotate(value);
                    case 3 -> normalizer.mirror(value == 1);
                    case 4 -> {
                        if(value<1000 || value>max) {reply.accept(false,max);return;}
                        zoomMilli=value; applyRepeating();
                    }
                    case 5 -> {
                        if(value==1 && !Boolean.TRUE.equals(info.get(CameraCharacteristics.FLASH_INFO_AVAILABLE))) {reply.accept(false,max);return;}
                        torch=value==1; applyRepeating();
                    }
                    case 6 -> {
                        int[] modes=info.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES);
                        if(value==1 && (modes==null || java.util.Arrays.stream(modes).noneMatch(v->v==CaptureRequest.CONTROL_AF_MODE_AUTO))) {reply.accept(false,max);return;}
                        focusLock=value==1; applyRepeating();
                        repeating.set(CaptureRequest.CONTROL_AF_TRIGGER,focusLock ? CaptureRequest.CONTROL_AF_TRIGGER_START : CaptureRequest.CONTROL_AF_TRIGGER_CANCEL);
                        try {captureSession.capture(repeating.build(),captureCallback,cameraHandler);}
                        finally {repeating.set(CaptureRequest.CONTROL_AF_TRIGGER,CaptureRequest.CONTROL_AF_TRIGGER_IDLE);}
                    }
                    case 7 -> {
                        if(value==1 && !Boolean.TRUE.equals(info.get(CameraCharacteristics.CONTROL_AE_LOCK_AVAILABLE))) {reply.accept(false,max);return;}
                        exposureLock=value==1; applyRepeating();
                    }
                    case 8 -> { }
                    case 9 -> {
                        Size next = switch (value) {
                            case 720 -> new Size(1280, 720);
                            case 1080 -> new Size(1920, 1080);
                            default -> throw new IllegalArgumentException("Invalid capture resolution");
                        };
                        if (!next.equals(captureSize)) {
                            var map = info.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
                            if (pendingLens != null || map == null || !containsSize(map.getOutputSizes(SurfaceTexture.class), next)
                                    || map.getOutputMinFrameDuration(SurfaceTexture.class, next) > (1000000000L + captureFpsRange.getUpper()-1)/captureFpsRange.getUpper()) {
                                reply.accept(false, max); return;
                            }
                            previousCaptureSize = captureSize;
                            captureSize = next;
                            pendingLens = reply;
                            repeating = null;
                            captureSession.close();
                            captureSession = null;
                            normalizer.setCaptureSize(next.getWidth(), next.getHeight());
                            configureSession(cameraDevice);
                            return;
                        }
                    }
                    default -> {reply.accept(false,max);return;}
                }
                reply.accept(true, maximumZoom());
            } catch (CameraAccessException | RuntimeException e) {reply.accept(false,max);}
        })) reply.accept(false,1000);
    }

    private int maximumZoom() throws CameraAccessException {
        CameraCharacteristics c=context.getSystemService(CameraManager.class).getCameraCharacteristics(activeId);
        Float max=c.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM);
        if(Build.VERSION.SDK_INT>=30) {
            Range<Float> ratio=c.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE);
            if (ratio != null) max = ratio.getUpper() / (targetZoomRatio == null ? 1f : targetZoomRatio);
        }
        return max==null?1000:Math.max(1000,Math.min(1000000,(int)(max*1000)));
    }

    private void applyRepeating() throws CameraAccessException {
        CameraCharacteristics c=context.getSystemService(CameraManager.class).getCameraCharacteristics(activeId);
        float zoom=zoomMilli/1000f;
        if(Build.VERSION.SDK_INT>=30 && c.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE)!=null) {
            Range<Float> limits = c.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE);
            float base = targetZoomRatio == null ? 1f : targetZoomRatio;
            repeating.set(CaptureRequest.CONTROL_ZOOM_RATIO, limits.clamp(zoom * base));
        } else {
            android.graphics.Rect rect=c.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE);
            if(rect!=null) {
                int dx=(int)(rect.width()*(1-1/zoom)/2), dy=(int)(rect.height()*(1-1/zoom)/2);
                repeating.set(CaptureRequest.SCALER_CROP_REGION,new android.graphics.Rect(rect.left+dx,rect.top+dy,rect.right-dx,rect.bottom-dy));
            }
        }
        if(Boolean.TRUE.equals(c.get(CameraCharacteristics.FLASH_INFO_AVAILABLE)))
            repeating.set(CaptureRequest.FLASH_MODE,torch?CaptureRequest.FLASH_MODE_TORCH:CaptureRequest.FLASH_MODE_OFF);
        if(Boolean.TRUE.equals(c.get(CameraCharacteristics.CONTROL_AE_LOCK_AVAILABLE)))
            repeating.set(CaptureRequest.CONTROL_AE_LOCK,exposureLock);
        int[] modes=c.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES);
        if(focusLock) repeating.set(CaptureRequest.CONTROL_AF_MODE,CaptureRequest.CONTROL_AF_MODE_AUTO);
        else if(modes!=null && java.util.Arrays.stream(modes).anyMatch(v->v==CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO))
            repeating.set(CaptureRequest.CONTROL_AF_MODE,CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO);
        captureSession.setRepeatingRequest(repeating.build(),captureCallback,cameraHandler);
    }

    private record Lens(String logical, Float zoom, double focal, int orientation) {}
    private static double equivalentFocal(CameraCharacteristics info) {
        var sensor = info.get(CameraCharacteristics.SENSOR_INFO_PHYSICAL_SIZE);
        float[] focal = info.get(CameraCharacteristics.LENS_INFO_AVAILABLE_FOCAL_LENGTHS);
        return sensor == null || focal == null || focal.length == 0 ? 0 : focal[0] * 36.0 / sensor.getWidth();
    }
    private boolean switchLens(CameraManager manager,int kind,java.util.function.BiConsumer<Boolean,Integer> reply) throws CameraAccessException {
        int facing=kind==1?CameraCharacteristics.LENS_FACING_FRONT:CameraCharacteristics.LENS_FACING_BACK;
        List<Lens> lenses=new ArrayList<>();
        for(String id: manager.getCameraIdList()) {
            CameraCharacteristics c=manager.getCameraCharacteristics(id);
            if(!Integer.valueOf(facing).equals(c.get(CameraCharacteristics.LENS_FACING))) continue;
            if(kind<=2) { lenses.add(new Lens(id,null,1,normalizeOrientation(c.get(CameraCharacteristics.SENSOR_ORIENTATION))));break; }
            int orientation = normalizeOrientation(c.get(CameraCharacteristics.SENSOR_ORIENTATION));
            double main = equivalentFocal(c);
            if (main > 0) lenses.add(new Lens(id, null, main, orientation));
            if (main <= 0) continue;
            if (Build.VERSION.SDK_INT >= 30) {
            var zoomRange = c.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE);
            if (zoomRange == null) continue;
            for (String physical : c.getPhysicalCameraIds()) {
                double focal = equivalentFocal(manager.getCameraCharacteristics(physical));
                float ratio = (float)(focal / main);
                if (zoomRange.contains(ratio)) lenses.add(new Lens(id, ratio, focal, orientation));
            }
            }
        }
        lenses.sort(java.util.Comparator.comparingDouble(Lens::focal));
        if(lenses.isEmpty()) throw new IllegalArgumentException("Lens unavailable");
        Lens next=kind==4?lenses.get(lenses.size()-1):lenses.get(0);
        if((kind==3 && next.focal()>=22) || (kind==4 && next.focal()<40)) throw new IllegalArgumentException("Optical lens unavailable");
        if (next.logical().equals(activeId)) {
            targetZoomRatio = next.zoom();
            zoomMilli = 1000;
            applyRepeating();
            return false;
        }
        CameraCharacteristics c=manager.getCameraCharacteristics(next.logical());
        var map=c.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
        if(map==null || !containsSize(map.getOutputSizes(SurfaceTexture.class),captureSize)
            || map.getOutputMinFrameDuration(SurfaceTexture.class,captureSize)>(1000000000L+captureFpsRange.getUpper()-1)/captureFpsRange.getUpper())
            throw new IllegalArgumentException("Lens cannot sustain current capture mode");
        Range<Integer>[] ranges=manager.getCameraCharacteristics(next.logical()).get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES);
        Range<Integer> nextRange=null;
        if(ranges!=null) for(Range<Integer> range:ranges) {
            if(range.getUpper().equals(captureFpsRange.getUpper()) && (nextRange==null || range.getLower()>nextRange.getLower())) nextRange=range;
        }
        if(nextRange==null) throw new IllegalArgumentException("Lens frame rate unavailable");
        previousLens = new Lens(activeId, targetZoomRatio, 0, sensorOrientationDegrees);
        previousFps = captureFpsRange;
        ++deviceGeneration; repeating=null; captureSession.close(); captureSession=null;
        cameraDevice.close(); cameraDevice=null;
        activeId=next.logical(); sensorOrientationDegrees=next.orientation();
        lensFacing=mapFacing(facing); sourceKey=activeId;
        torch=false;focusLock=false;exposureLock=false;zoomMilli=1000;targetZoomRatio=next.zoom();
        normalizer.setOrientation(sensorOrientationDegrees); captureFpsRange=nextRange;
        lastEncodedProgressMillis=SystemClock.elapsedRealtime();
        pendingLens=reply;
        try { openDevice(manager); }
        catch (CameraAccessException | RuntimeException e) { recoverLens("Lens open failed"); }
        return true;
    }

    private final CameraCaptureSession.CaptureCallback captureCallback =
            new CameraCaptureSession.CaptureCallback() {
                @Override
                public void onCaptureCompleted(
                        CameraCaptureSession session,
                        CaptureRequest request,
                        TotalCaptureResult result) {
                    Long timestamp = result.get(CaptureResult.SENSOR_TIMESTAMP);
                    Size size;
                    synchronized (lock) {
                        if (session != captureSession || closed) return;
                        size = captureSize;
                    }
                    if (timestamp == null || timestamp < 0 || size == null) {
                        fail("Camera2 result is missing a valid sensor timestamp or size");
                        return;
                    }
                    if (pendingLens != null) {
                        try {
                            pendingLens.accept(true, maximumZoom());
                            pendingLens = null;
                            previousLens = null;
                            previousCaptureSize = null;
                        } catch (CameraAccessException e) {
                            recoverLens("Unable to confirm new lens");
                            return;
                        }
                    }
                    listener.onFrame(new FrameObservation(
                            size.getWidth(),
                            size.getHeight(),
                            timestamp,
                            ++sequence,
                            sensorOrientationDegrees,
                            lensFacing));
                    drainEncoder();
                }
            };

    private void drainEncoder() {
        MediaCodecSurfaceEncoder current;
        LoopbackAvcSender currentSender;
        synchronized (lock) {
            current = encoder;
            currentSender = sender;
        }
        if (current == null || currentSender == null) {
            return;
        }
        current.takeOutputConfig().ifPresent(currentSender::setCodecConfig);
        MediaCodecSurfaceEncoder.RuntimeInfo runtimeInfo = current.runtimeInfo();
        if (runtimeInfo.actualLatencyFrames() != lastReportedLatencyFrames) {
            lastReportedLatencyFrames = runtimeInfo.actualLatencyFrames();
            listener.onEncoderStatus(
                    runtimeInfo.codecName(),
                    runtimeInfo.requestedLatencyFrames(),
                    runtimeInfo.actualLatencyFrames());
        }
        for (int index = 0; index < AvcEncoderConfig.MAX_QUEUE_CAPACITY; index++) {
            java.util.Optional<EncodedAvcAccessUnit> unit = current.pollAccessUnit();
            if (unit.isEmpty()) {
                break;
            }
            EncodedAvcAccessUnit accessUnit = unit.orElseThrow();
            currentSender.offer(accessUnit);
            synchronized (lock) {
                lastEncodedProgressMillis = SystemClock.elapsedRealtime();
            }
            listener.onEncodedAccessUnit(accessUnit, current.droppedAccessUnits());
        }
        current.takeLastError().ifPresent(this::fail);
    }

    private void scheduleProgressWatchdog() {
        Handler handler;
        synchronized (lock) {
            if (closed || progressFailureReported || lastEncodedProgressMillis < 0) {
                return;
            }
            handler = cameraHandler;
        }
        if (handler == null
                || !handler.postDelayed(
                        progressWatchdog,
                        CameraProgressWatchdog.CHECK_INTERVAL_MILLIS)) {
            fail("Camera progress watchdog could not be scheduled");
        }
    }

    private void checkProgressWatchdog() {
        long lastProgress;
        synchronized (lock) {
            if (closed || progressFailureReported) {
                return;
            }
            lastProgress = lastEncodedProgressMillis;
        }
        long now = SystemClock.elapsedRealtime();
        if (lastProgress >= 0 && CameraProgressWatchdog.isExpired(now, lastProgress)) {
            if (previousLens != null) {
                lastEncodedProgressMillis = now;
                recoverLens("New lens did not start producing frames");
                scheduleProgressWatchdog();
                return;
            }
            synchronized (lock) {
                if (closed || progressFailureReported) {
                    return;
                }
                progressFailureReported = true;
            }
            fail("Camera stream stalled: no encoded progress for "
                    + CameraProgressWatchdog.STALL_TIMEOUT_MILLIS
                    + " ms");
            return;
        }
        scheduleProgressWatchdog();
    }

    private Executor executor() {
        Handler handler;
        synchronized (lock) {
            handler = cameraHandler;
        }
        if (handler == null) {
            throw new IllegalStateException("camera thread is unavailable");
        }
        return command -> {
            if (!handler.post(command)) {
                fail("Camera2 callback thread stopped");
            }
        };
    }

    private static Selection selectCamera(
            CameraManager manager,
            FrameObservation.LensFacing preferredFacing,
            CameraSourceSelection preferredSource) throws CameraAccessException {
        if (preferredSource != null) {
            CameraCharacteristics logical =
                    manager.getCameraCharacteristics(preferredSource.cameraId());
            return selectionFor(
                    preferredSource.cameraId(),
                    preferredSource.targetZoomRatioMilli(),
                    logical,
                    logical);
        }
        List<Selection> candidates = new ArrayList<>();
        for (String cameraId : manager.getCameraIdList()) {
            CameraCharacteristics characteristics = manager.getCameraCharacteristics(cameraId);
            try {
                candidates.add(selectionFor(
                        cameraId, null, characteristics, characteristics));
            } catch (IllegalStateException unavailable) {
                // A directly openable metadata entry without shared outputs is not a stream candidate.
            }
        }
        if (candidates.isEmpty()) {
            throw new IllegalStateException("no shared Camera2 preview/MediaCodec size is available");
        }
        List<FrameObservation.LensFacing> availableFacings =
                new ArrayList<>(candidates.size());
        for (Selection candidate : candidates) {
            availableFacings.add(candidate.lensFacing());
        }
        FrameObservation.LensFacing selectedFacing =
                CameraFacingPolicy.select(preferredFacing, availableFacings);
        for (Selection candidate : candidates) {
            if (candidate.lensFacing() == selectedFacing) {
                return candidate;
            }
        }
        throw new IllegalStateException("selected camera facing disappeared");
    }

    private static Selection selectionFor(
            String cameraId,
            Integer targetZoomRatioMilli,
            CameraCharacteristics logicalCharacteristics,
            CameraCharacteristics streamCharacteristics) {
        android.hardware.camera2.params.StreamConfigurationMap map =
                streamCharacteristics.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
        if (map == null) {
            throw new IllegalStateException("selected camera has no stream configuration map");
        }
        Size[] codecSizes = map.getOutputSizes(MediaCodec.class);
        Size[] previewSizes = map.getOutputSizes(SurfaceTexture.class);
        if (codecSizes == null
                || codecSizes.length == 0
                || previewSizes == null
                || previewSizes.length == 0) {
            throw new IllegalStateException("selected camera has no shared output sizes");
        }
        Integer androidFacing = logicalCharacteristics.get(CameraCharacteristics.LENS_FACING);
        Integer orientation = logicalCharacteristics.get(CameraCharacteristics.SENSOR_ORIENTATION);
        String key = targetZoomRatioMilli == null
                ? cameraId + "@auto"
                : cameraId + "@" + String.format(
                        java.util.Locale.ROOT,
                        "%.3fx",
                        targetZoomRatioMilli / 1_000.0f);
        CaptureMode mode = chooseMode(map, codecSizes, previewSizes, streamCharacteristics.get(
                CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES));
        return new Selection(
                cameraId,
                key,
                targetZoomRatioMilli == null ? null : targetZoomRatioMilli / 1_000.0f,
                mode.size(), mode.range(),
                normalizeOrientation(orientation),
                mapFacing(androidFacing));
    }

    private record CaptureMode(Size size, Range<Integer> range) {}

    private static CaptureMode chooseMode(android.hardware.camera2.params.StreamConfigurationMap map,
            Size[] codecSizes, Size[] previewSizes, Range<Integer>[] ranges) {
        if (ranges == null) throw new IllegalStateException("Camera has no AE frame rate ranges");
        for (Size size : List.of(new Size(1920, 1080), new Size(1280, 720))) {
            if (!containsSize(codecSizes, size) || !containsSize(previewSizes, size)) continue;
            long duration = Math.max(map.getOutputMinFrameDuration(MediaCodec.class, size),
                    map.getOutputMinFrameDuration(SurfaceTexture.class, size));
            for (int fps : new int[] {60, 30}) {
                if (duration > (1_000_000_000L + fps - 1) / fps) continue;
                Range<Integer> best = null;
                for (Range<Integer> range : ranges) {
                    if (range.getUpper() == fps && (best == null || range.getLower() > best.getLower())) best = range;
                }
                if (best != null && MediaCodecSurfaceEncoder.hardwareEncoder(size.getWidth(), size.getHeight(), fps, false) != null)
                    return new CaptureMode(size, best);
            }
        }
        throw new IllegalStateException("No camera and hardware encoder mode in common");
    }

    private static boolean containsSize(Size[] sizes, Size expected) {
        if (sizes == null) return false;
        for (Size size : sizes) {
            if (size.equals(expected)) {
                return true;
            }
        }
        return false;
    }

    private static AvcEncoderConfig configForSize(
            Size size, int fps, AvcQualityPreset qualityPreset, int clockwiseRotationDegrees, boolean hevc) {
        return new AvcEncoderConfig(
                size.getWidth(),
                size.getHeight(),
                fps,
                Math.min(AvcEncoderConfig.MAX_BITRATE_BITS_PER_SECOND,
                        qualityPreset.bitrateForDimensions(size.getWidth(), size.getHeight()) * fps / 30),
                clockwiseRotationDegrees,
                1,
                2, hevc);
    }

    private static int normalizeOrientation(Integer orientation) {
        if (orientation == null) {
            return 0;
        }
        return switch (orientation) {
            case 0, 90, 180, 270 -> orientation;
            default -> 0;
        };
    }

    private static FrameObservation.LensFacing mapFacing(Integer facing) {
        if (facing == null) {
            return FrameObservation.LensFacing.UNKNOWN;
        }
        return switch (facing) {
            case CameraCharacteristics.LENS_FACING_FRONT -> FrameObservation.LensFacing.FRONT;
            case CameraCharacteristics.LENS_FACING_BACK -> FrameObservation.LensFacing.BACK;
            case CameraCharacteristics.LENS_FACING_EXTERNAL -> FrameObservation.LensFacing.EXTERNAL;
            default -> FrameObservation.LensFacing.UNKNOWN;
        };
    }

    private void fail(String reason) {
        synchronized (lock) {
            if (closed) {
                return;
            }
        }
        listener.onError(reason);
    }

    @Override
    public void close() {
        CameraCaptureSession session;
        CameraDevice device;
        MediaCodecSurfaceEncoder currentEncoder;
        LoopbackAvcSender currentSender;
        Surface display;
        HandlerThread thread;
        Handler handler;
        synchronized (lock) {
            if (closed) {
                notifyClosedOnce();
                return;
            }
            closed = true;
            session = captureSession;
            captureSession = null;
            device = cameraDevice;
            cameraDevice = null;
            currentEncoder = encoder;
            encoder = null;
            currentSender = sender;
            sender = null;
            display = previewSurface;
            previewSurface = null;
            captureSize = null;
            thread = cameraThread;
            handler = cameraHandler;
            cameraThread = null;
            cameraHandler = null;
        }

        if (session != null) {
            session.close();
        }
        if (device != null) {
            device.close();
        }
        if (normalizer != null) normalizer.close();
        if (currentEncoder != null) {
            currentEncoder.close();
        }
        if (currentSender != null) {
            currentSender.close();
        }
        if (display != null) {
            display.release();
        }
        if (handler != null) {
            handler.removeCallbacks(progressWatchdog);
        }
        if (thread != null) {
            thread.quitSafely();
        }
        notifyClosedOnce();
    }

    private void notifyClosedOnce() {
        synchronized (lock) {
            if (closeNotified) {
                return;
            }
            closeNotified = true;
        }
        listener.onClosed();
    }

    private record Selection(
            String cameraId,
            String sourceKey,
            Float targetZoomRatio,
            Size size,
            Range<Integer> fpsRange,
            int sensorOrientationDegrees,
            FrameObservation.LensFacing lensFacing) {}
}
