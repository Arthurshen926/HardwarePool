package dev.capyio.android;

import android.Manifest;
import android.annotation.SuppressLint;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.BroadcastReceiver;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.ServiceConnection;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.database.ContentObserver;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.os.VibratorManager;
import android.provider.Settings;
import android.webkit.JavascriptInterface;
import android.webkit.WebView;
import android.graphics.Rect;
import android.view.MotionEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.TextView;
import android.widget.Toast;

import dev.capyio.android.input.CapyAccessibilityKvmService;
import dev.capyio.android.contract.ActualAudioFormat;
import dev.capyio.android.contract.AudioCapabilityKind;
import dev.capyio.android.contract.AudioCapabilitySnapshot;
import dev.capyio.android.contract.AudioCapabilityState;
import dev.capyio.android.contract.AudioNodeSnapshot;
import dev.capyio.android.contract.CapabilityLifecycleSnapshot;
import dev.capyio.android.contract.CapabilityLifecycleState;
import dev.capyio.android.contract.GamepadControlsSnapshot;
import dev.capyio.android.contract.TouchpadContactSnapshot;
import io.capyio.camera.lab.UnifiedCameraNodeFacade;

import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.atomic.AtomicBoolean;

public final class MainActivity extends Activity {
    private static final int REQUEST_AUDIO_PERMISSIONS = 8101;
    private static final int REQUEST_CAMERA_PERMISSIONS = 8102;
    private static final int REQUEST_CONNECTED_DEVICE_NOTIFICATION = 8103;
    private static final long REFRESH_INTERVAL_MILLIS = 250;
    private static final String TOUCHPAD_HAPTIC_PREFS = "touchpad_haptics";
    private static final String TOUCHPAD_HAPTIC_STRENGTH = "strength";
    private static final String UI_PREFS = "capyio-ui";
    private static final String SCREEN_ORIENTATION_KEY = "screen-orientation";
    private static final String SHARED_UI_URL = AndroidAssetWebViewClient.ORIGIN
            + "/capyio-ui/index.html?view=quick";

    private final Handler handler = new Handler(Looper.getMainLooper());
    private final AtomicBoolean refreshQueued = new AtomicBoolean();
    private final Runnable refreshTask = () -> {
        refreshQueued.set(false);
        renderLatest();
    };

    private final Runnable displayWake = new Runnable() {
        @Override public void run() {
            AudioNodeService.NodeBinder owner = binder;
            if (!uiInputActive || owner == null || isFinishing() || isDestroyed()) return;
            long handle = owner.displayRuntime();
            String incoming = OfficeDisplaySession.incomingRoute(handle);
            if (officeDisplay != null && officeDisplay.isShowing() && officeDisplay.hasRoute()
                    && !officeDisplay.displaysRoute(incoming)) {
                officeDisplay.routeEnded();
                officeDisplay = null;
            }
            if (!incoming.isEmpty() && (officeDisplay == null
                    || (!officeDisplay.isShowing() && !officeDisplay.displaysRoute(incoming)))) {
                if (officeDisplay != null) officeDisplay.routeEnded();
                officeDisplay = new OfficeDisplaySession(MainActivity.this, handle);
                officeDisplay.openIncoming(incoming);
            }
            handler.postDelayed(this, REFRESH_INTERVAL_MILLIS);
        }
    };

    private void stopOfficeDisplay() {
        if (officeDisplay != null && officeDisplay.isShowing()) {
            officeDisplay.close();
            return;
        }
        AudioNodeService.NodeBinder owner = binder;
        if (owner != null) {
            try { OfficeDisplaySession.stopDisplayRoute(owner.displayRuntime(), ""); }
            catch (IllegalStateException error) {
                android.util.Log.w("CapyIO", "Office display stop failed", error);
            }
        }
    }

    private void publishDisplayAndWatch() {
        handler.removeCallbacks(displayWake);
        AudioNodeService.NodeBinder owner = binder;
        if (uiInputActive && owner != null && !isFinishing() && !isDestroyed()) {
            OfficeDisplaySession.publishInventory(this, owner.displayRuntime());
            handler.post(displayWake);
        }
    }

    private final ServiceConnection serviceConnection = new ServiceConnection() {
        @Override
        public void onServiceConnected(ComponentName name, IBinder service) {
            binder = (AudioNodeService.NodeBinder) service;
            binder.setStateListener(MainActivity.this::scheduleRefresh);
            binder.refreshPermissionPublication();
            publishDisplayAndWatch();
            scheduleRefresh(0);
        }

        @Override
        public void onServiceDisconnected(ComponentName name) {
            if (binder != null) {
                binder.setStateListener(null);
            }
            binder = null;
            handler.removeCallbacks(displayWake);
            if (officeDisplay != null) { officeDisplay.routeEnded(); officeDisplay = null; }
            handler.removeCallbacks(refreshTask);
            refreshQueued.set(false);
            dispatchSharedUiState();
        }
    };

    private volatile AudioNodeService.NodeBinder binder;
    private OfficeDisplaySession officeDisplay;
    private AudioCapabilityKind pendingStart;
    private boolean pendingCameraStart;
    private AndroidCapabilityCommand.Target pendingConnectedDeviceStart;
    private boolean bound;
    private volatile boolean uiInputActive;
    private Runnable stopKvmObserver;

    private TextView nodeIdView;
    private TextView permissionView;
    private TextView speakerTransportView;
    private TextView microphoneTransportView;
    private CapabilityViews microphoneViews;
    private CapabilityViews speakerViews;
    private View nativeControls;
    private WebView sharedUi;
    private boolean sharedUiLoaded;
    private boolean touchpadImmersive;
    private volatile boolean tabletTouchpadOpen;
    private boolean touchpadSurfaceVisible;
    private android.window.OnBackInvokedCallback touchpadBack;

    private void touchpadBack() {
        AudioNodeService.NodeBinder current = binder;
        if (current != null) current.stopTouchpadUse();
        touchpadSurfaceVisible = false;
        tabletTouchpadOpen = false;
        updateTouchpadBack();
        sharedUi.evaluateJavascript("window.dispatchEvent(new Event('capyio-touchpad-exit'))", null);
    }

    private void updateTouchpadBack() {
        if (android.os.Build.VERSION.SDK_INT < 33) return;
        if (touchpadBack != null) {
            getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(touchpadBack);
            touchpadBack = null;
        }
        if (tabletTouchpadOpen || touchpadSurfaceVisible) {
            touchpadBack = this::touchpadBack;
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    android.window.OnBackInvokedDispatcher.PRIORITY_OVERLAY, touchpadBack);
        }
    }

    @Override @SuppressWarnings("deprecation")
    public void onBackPressed() {
        if (tabletTouchpadOpen || touchpadSurfaceVisible) touchpadBack();
        else super.onBackPressed();
    }
    private volatile int touchpadRawDowns;
    private volatile int touchpadRawPointerDowns;
    private volatile int touchpadRawCancels;
    private volatile int touchpadRawMaxPointers;

    @Override
    public boolean dispatchTouchEvent(MotionEvent event) {
        if (touchpadImmersive) {
            int action = event.getActionMasked();
            if (action == MotionEvent.ACTION_DOWN) touchpadRawDowns++;
            else if (action == MotionEvent.ACTION_POINTER_DOWN) touchpadRawPointerDowns++;
            else if (action == MotionEvent.ACTION_CANCEL) touchpadRawCancels++;
            touchpadRawMaxPointers = Math.max(touchpadRawMaxPointers, event.getPointerCount());
        }
        return super.dispatchTouchEvent(event);
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        applyScreenOrientationLock(savedScreenOrientationMode());
        setContentView(R.layout.activity_main);
        configureSystemBarInsets();
        nativeControls = findViewById(R.id.native_controls);
        sharedUi = findViewById(R.id.shared_ui);
        configureSharedUi();
        nodeIdView = findViewById(R.id.node_id);
        permissionView = findViewById(R.id.permission_state);
        microphoneViews = new CapabilityViews(
                findViewById(R.id.microphone_state),
                findViewById(R.id.microphone_format),
                findViewById(R.id.microphone_frames),
                findViewById(R.id.microphone_problem),
                findViewById(R.id.start_microphone),
                findViewById(R.id.stop_microphone));
        speakerViews = new CapabilityViews(
                findViewById(R.id.speaker_state),
                findViewById(R.id.speaker_format),
                findViewById(R.id.speaker_frames),
                findViewById(R.id.speaker_problem),
                findViewById(R.id.start_speaker),
                findViewById(R.id.stop_speaker));
        speakerTransportView = findViewById(R.id.speaker_transport);
        microphoneTransportView = findViewById(R.id.microphone_transport);

        microphoneViews.start.setOnClickListener(view -> requestStart(
                AudioCapabilityKind.MICROPHONE_SOURCE));
        microphoneViews.stop.setOnClickListener(view ->
                AudioNodeService.stopMicrophone(this));
        speakerViews.start.setOnClickListener(view -> requestStart(
                AudioCapabilityKind.SPEAKER_SINK));
        speakerViews.stop.setOnClickListener(view -> AudioNodeService.stopSpeaker(this));
        findViewById(R.id.open_shared_ui).setOnClickListener(view -> showSharedUi());
        renderPermissionState(null);
        showSharedUi();
    }

    @Override
    public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        // Keep the existing WebView, input surface and service binding on rotation.
        // Release controls whose pointer coordinates belonged to the previous size.
        AudioNodeService.NodeBinder current = binder;
        if (current != null) current.releaseUiInputs();
        sharedUi.post(() -> {
            if (isDestroyed() || isFinishing()) return;
            if (touchpadImmersive) {
                sharedUi.setSystemGestureExclusionRects(List.of(
                        new Rect(0, 0, sharedUi.getWidth(), sharedUi.getHeight())));
            }
            findViewById(R.id.activity_root).requestApplyInsets();
            publishDisplayAndWatch();
        });
    }

    @SuppressWarnings("deprecation")
    private void configureSystemBarInsets() {
        View root = findViewById(R.id.activity_root);
        root.setOnApplyWindowInsetsListener((view, windowInsets) -> {
            if (touchpadImmersive) {
                view.setPadding(0, 0, 0, 0);
                return windowInsets;
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                android.graphics.Insets bars = windowInsets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                android.graphics.Insets stableTop = windowInsets.getInsetsIgnoringVisibility(
                        WindowInsets.Type.statusBars() | WindowInsets.Type.displayCutout());
                view.setPadding(
                        bars.left,
                        Math.max(bars.top, stableTop.top),
                        bars.right,
                        bars.bottom);
            } else {
                view.setPadding(
                        windowInsets.getSystemWindowInsetLeft(),
                        windowInsets.getStableInsetTop(),
                        windowInsets.getSystemWindowInsetRight(),
                        windowInsets.getSystemWindowInsetBottom());
            }
            return windowInsets;
        });
        root.requestApplyInsets();
    }

    @SuppressLint("SetJavaScriptEnabled")
    @SuppressWarnings("deprecation")
    private void configureSharedUi() {
        if (BuildConfig.DEBUG) {
            WebView.setWebContentsDebuggingEnabled(true);
        }
        sharedUi.getSettings().setJavaScriptEnabled(true);
        sharedUi.getSettings().setAllowContentAccess(false);
        sharedUi.getSettings().setAllowFileAccess(false);
        sharedUi.getSettings().setAllowFileAccessFromFileURLs(false);
        sharedUi.getSettings().setAllowUniversalAccessFromFileURLs(false);
        sharedUi.getSettings().setBlockNetworkLoads(false);
        sharedUi.addJavascriptInterface(new ObserverBridge(), "CapyIOAndroid");
        sharedUi.setWebViewClient(new AndroidAssetWebViewClient(getAssets()));
    }

    private void showSharedUi() {
        nativeControls.setVisibility(View.GONE);
        sharedUi.setVisibility(View.VISIBLE);
        if (!sharedUiLoaded) {
            sharedUiLoaded = true;
            sharedUi.loadUrl(SHARED_UI_URL);
        } else {
            dispatchSharedUiState();
        }
    }

    private void hideSharedUi() {
        sharedUi.setVisibility(View.GONE);
        nativeControls.setVisibility(View.VISIBLE);
        scheduleRefresh(0);
    }

    @Override
    protected void onStart() {
        super.onStart();
        try {
            AudioNodeService.restoreBackgroundWaiting(this);
        } catch (RuntimeException unavailable) {
            // Android may reject a foreground start; the next explicit toggle
            // will show failure rather than claiming the Node is online.
        }
        bound = bindService(
                new Intent(this, AudioNodeService.class),
                serviceConnection,
                Context.BIND_AUTO_CREATE);
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (binder != null) binder.refreshPermissionPublication();
        uiInputActive = true;
        publishDisplayAndWatch();
        if (Build.VERSION.SDK_INT >= 33) {
            ContentObserver enabledServices = new ContentObserver(handler) {
                @Override public void onChange(boolean selfChange) { notifyKvmState(); }
            };
            getContentResolver().registerContentObserver(
                    Settings.Secure.getUriFor(Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES),
                    false, enabledServices);
            BroadcastReceiver endpoint = new BroadcastReceiver() {
                @Override public void onReceive(Context context, Intent intent) { notifyKvmState(); }
            };
            registerReceiver(endpoint, new IntentFilter(CapyAccessibilityKvmService.ACTION_STATE_CHANGED),
                    Context.RECEIVER_NOT_EXPORTED);
            stopKvmObserver = () -> {
                unregisterReceiver(endpoint);
                getContentResolver().unregisterContentObserver(enabledServices);
            };
        }
        notifyKvmState();
    }

    private void notifyKvmState() {
        if (uiInputActive && sharedUiLoaded && !isDestroyed() && !isFinishing()) {
            sharedUi.evaluateJavascript("window.dispatchEvent(new Event('capyio-kvm-state'))", null);
        }
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus && !isDestroyed() && !isFinishing()) {
            handler.postDelayed(() -> {
                AudioNodeService.NodeBinder current = binder;
                if (current != null) current.onWindowFocusGained();
            }, 80L);
        }
    }

    @Override
    protected void onPause() {
        uiInputActive = false;
        handler.removeCallbacks(displayWake);
        if (stopKvmObserver != null) {
            stopKvmObserver.run();
            stopKvmObserver = null;
        }
        AudioNodeService.NodeBinder current = binder;
        if (current != null) {
            current.releaseUiInputs();
        }
        super.onPause();
    }

    @Override
    protected void onStop() {
        if (tabletTouchpadOpen || touchpadSurfaceVisible) touchpadBack();
        stopOfficeDisplay();
        officeDisplay = null;
        if (binder != null) OfficeDisplaySession.withdrawInventory(binder.displayRuntime());
        handler.removeCallbacks(displayWake);
        handler.removeCallbacks(refreshTask);
        refreshQueued.set(false);
        if (binder != null) {
            binder.setStateListener(null);
            binder = null;
        }
        if (bound) {
            unbindService(serviceConnection);
            bound = false;
        }
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        sharedUi.removeJavascriptInterface("CapyIOAndroid");
        sharedUi.destroy();
        super.onDestroy();
    }

    @Override
    public void onRequestPermissionsResult(
            int requestCode,
            String[] permissions,
            int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == REQUEST_CAMERA_PERMISSIONS) {
            if (binder != null) binder.refreshPermissionPublication();
            boolean requested = pendingCameraStart;
            pendingCameraStart = false;
            if (requested && cameraPermissionsGranted()) {
                UnifiedCameraNodeFacade.start(this);
                renderPermissionState(null);
            } else {
                renderPermissionState(getString(R.string.permission_denied));
            }
            dispatchSharedUiState();
            return;
        }
        if (requestCode == REQUEST_CONNECTED_DEVICE_NOTIFICATION) {
            AndroidCapabilityCommand.Target requested = pendingConnectedDeviceStart;
            pendingConnectedDeviceStart = null;
            if (requested != null && notificationPermissionGranted()) {
                startConnectedDeviceCapability(requested);
                renderPermissionState(null);
            } else {
                renderPermissionState(getString(R.string.permission_denied));
            }
            dispatchSharedUiState();
            return;
        }
        if (requestCode != REQUEST_AUDIO_PERMISSIONS) {
            return;
        }
        AudioCapabilityKind requested = pendingStart;
        pendingStart = null;
        if (requested != null && requiredPermissionsGranted(requested)) {
            startCapability(requested);
            renderPermissionState(null);
        } else {
            renderPermissionState(getString(R.string.permission_denied));
        }
    }



    private void requestStart(AudioCapabilityKind kind) {
        List<String> missing = new ArrayList<>();
        if (kind == AudioCapabilityKind.MICROPHONE_SOURCE
                && checkSelfPermission(Manifest.permission.RECORD_AUDIO)
                        != PackageManager.PERMISSION_GRANTED) {
            missing.add(Manifest.permission.RECORD_AUDIO);
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        != PackageManager.PERMISSION_GRANTED) {
            missing.add(Manifest.permission.POST_NOTIFICATIONS);
        }
        if (!missing.isEmpty()) {
            pendingStart = kind;
            requestPermissions(missing.toArray(new String[0]), REQUEST_AUDIO_PERMISSIONS);
            return;
        }
        startCapability(kind);
    }

    private boolean requiredPermissionsGranted(AudioCapabilityKind kind) {
        boolean microphoneGranted = kind != AudioCapabilityKind.MICROPHONE_SOURCE
                || checkSelfPermission(Manifest.permission.RECORD_AUDIO)
                        == PackageManager.PERMISSION_GRANTED;
        boolean notificationGranted = Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU
                || checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        == PackageManager.PERMISSION_GRANTED;
        return microphoneGranted && notificationGranted;
    }

    private void requestStartCamera() {
        List<String> missing = new ArrayList<>();
        if (checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            missing.add(Manifest.permission.CAMERA);
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        != PackageManager.PERMISSION_GRANTED) {
            missing.add(Manifest.permission.POST_NOTIFICATIONS);
        }
        if (!missing.isEmpty()) {
            pendingCameraStart = true;
            requestPermissions(missing.toArray(new String[0]), REQUEST_CAMERA_PERMISSIONS);
            return;
        }
        UnifiedCameraNodeFacade.start(this);
    }

    private boolean cameraPermissionsGranted() {
        boolean cameraGranted = checkSelfPermission(Manifest.permission.CAMERA)
                == PackageManager.PERMISSION_GRANTED;
        boolean notificationGranted = Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU
                || checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        == PackageManager.PERMISSION_GRANTED;
        return cameraGranted && notificationGranted;
    }

    private boolean notificationPermissionGranted() {
        return Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU
                || checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        == PackageManager.PERMISSION_GRANTED;
    }

    private void requestStartConnectedDevice(AndroidCapabilityCommand.Target target) {
        if (!notificationPermissionGranted()) {
            pendingConnectedDeviceStart = target;
            requestPermissions(
                    new String[] {Manifest.permission.POST_NOTIFICATIONS},
                    REQUEST_CONNECTED_DEVICE_NOTIFICATION);
            return;
        }
        startConnectedDeviceCapability(target);
    }

    private void startConnectedDeviceCapability(AndroidCapabilityCommand.Target target) {
        switch (target) {
            case IMU -> AudioNodeService.startImu(this);
            case GAMEPAD -> AudioNodeService.startGamepad(this);
            case TOUCHPAD -> AudioNodeService.startTouchpad(this);
            case HAPTICS -> AudioNodeService.startHaptics(this);
        }
    }

    private void startCapability(AudioCapabilityKind kind) {
        if (kind == AudioCapabilityKind.MICROPHONE_SOURCE) {
            AudioNodeService.startMicrophone(this);
        } else {
            AudioNodeService.startSpeaker(this);
        }
    }

    private void renderLatest() {
        if (binder == null) {
            return;
        }
        // The WebView owns its visible-panel polling. Do not render the hidden
        // legacy audio page or sustain a second 250 ms metrics loop behind it.
        if (nativeControls.getVisibility() != View.VISIBLE) {
            dispatchSharedUiState();
            return;
        }
        AudioNodeSnapshot snapshot = binder.snapshot();
        nodeIdView.setText(getString(R.string.node_id_format, snapshot.nodeId()));
        renderCapability(microphoneViews, snapshot.microphone());
        renderCapability(speakerViews, snapshot.speaker());
        MicrophoneSourceAdapter.TransportMetrics microphoneTransport =
                binder.microphoneTransportMetrics();
        microphoneTransportView.setText(getString(
                R.string.microphone_transport_format,
                microphoneTransport.packetsEmitted,
                microphoneTransport.packetsSent,
                microphoneTransport.datagramsSent,
                microphoneTransport.packetsDropped,
                microphoneTransport.bufferedBytes));
        SpeakerSinkAdapter.TransportMetrics transport = binder.speakerTransportMetrics();
        speakerTransportView.setText(getString(
                R.string.speaker_transport_format,
                transport.datagramsReceived,
                transport.wrongPeerDatagrams,
                transport.malformedDatagrams,
                transport.completedPackets,
                transport.partialEvictions,
                transport.fullPacketDrops + transport.fullByteDrops));
        renderPermissionState(null);
        dispatchSharedUiState();
        if (snapshot.microphone().state().ownsForegroundLifecycle()
                || snapshot.speaker().state().ownsForegroundLifecycle()) {
            scheduleRefresh();
        }
    }

    private void scheduleRefresh() {
        scheduleRefresh(REFRESH_INTERVAL_MILLIS);
    }

    private void scheduleRefresh(long delayMillis) {
        if (refreshQueued.compareAndSet(false, true)) {
            handler.postDelayed(refreshTask, delayMillis);
        }
    }

    private void renderCapability(CapabilityViews views, AudioCapabilitySnapshot capability) {
        views.state.setText(getString(R.string.state_format, capability.state().name()));
        ActualAudioFormat actualFormat = capability.actualFormat();
        if (actualFormat == null) {
            views.format.setText(R.string.format_pending);
        } else {
            views.format.setText(getString(
                    R.string.format_value,
                    actualFormat.sampleRateHz(),
                    actualFormat.channelCount(),
                    actualFormat.encoding(),
                    actualFormat.framesPerBuffer()));
        }
        views.frames.setText(getString(R.string.frames_format, capability.framesProcessed()));
        if (capability.problemCode() == null) {
            views.problem.setVisibility(View.GONE);
        } else {
            views.problem.setText(getString(R.string.problem_format, capability.problemCode()));
            views.problem.setVisibility(View.VISIBLE);
        }
        AudioCapabilityState state = capability.state();
        views.start.setEnabled(
                state == AudioCapabilityState.STOPPED || state == AudioCapabilityState.FAILED);
        views.stop.setEnabled(state != AudioCapabilityState.STOPPED);
    }

    private void renderPermissionState(String override) {
        if (override != null) {
            permissionView.setText(override);
            return;
        }
        boolean microphoneGranted = checkSelfPermission(Manifest.permission.RECORD_AUDIO)
                == PackageManager.PERMISSION_GRANTED;
        boolean notificationGranted = Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU
                || checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        == PackageManager.PERMISSION_GRANTED;
        permissionView.setText(microphoneGranted && notificationGranted
                ? R.string.permission_ready
                : R.string.permission_required);
    }

    private void dispatchSharedUiState() {
        // JavascriptInterface callbacks execute on JavaBridge, not the UI Looper.
        if (Looper.myLooper() != handler.getLooper()) {
            handler.post(this::dispatchSharedUiState);
            return;
        }
        if (isDestroyed() || isFinishing()) {
            return;
        }
        if (sharedUiLoaded && sharedUi.getVisibility() == View.VISIBLE) {
            sharedUi.evaluateJavascript(
                    "window.dispatchEvent(new Event('capyio-native-state'))",
                    null);
        }
    }

    @SuppressWarnings("deprecation")
    private void setTouchpadImmersive(boolean active) {
        if (touchpadImmersive == active || isDestroyed() || isFinishing()) {
            return;
        }
        touchpadImmersive = active;
        if (active) {
            touchpadRawDowns = 0;
            touchpadRawPointerDowns = 0;
            touchpadRawCancels = 0;
            touchpadRawMaxPointers = 0;
        }
        View root = findViewById(R.id.activity_root);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            WindowInsetsController controller = getWindow().getInsetsController();
            if (controller != null) {
                if (active) {
                    controller.hide(WindowInsets.Type.systemBars());
                    controller.setSystemBarsBehavior(
                            WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                } else {
                    controller.show(WindowInsets.Type.systemBars());
                }
            }
        } else if (active) {
            getWindow().getDecorView().setSystemUiVisibility(
                    View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                            | View.SYSTEM_UI_FLAG_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_LAYOUT_STABLE);
        } else {
            getWindow().getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_LAYOUT_STABLE);
        }
        if (active) {
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            root.setPadding(0, 0, 0, 0);
            sharedUi.post(() -> sharedUi.setSystemGestureExclusionRects(List.of(
                    new Rect(0, 0, sharedUi.getWidth(), sharedUi.getHeight()))));
        } else {
            getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            sharedUi.setSystemGestureExclusionRects(List.of());
            root.requestApplyInsets();
        }
    }

    @SuppressWarnings("deprecation")
    private boolean performTouchpadHaptic(String effect) {
        if (!touchpadImmersive || !("tap".equals(effect) || "drag".equals(effect))) {
            return false;
        }
        Vibrator vibrator;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            VibratorManager manager = getSystemService(VibratorManager.class);
            vibrator = manager == null ? null : manager.getDefaultVibrator();
        } else {
            vibrator = (Vibrator) getSystemService(Context.VIBRATOR_SERVICE);
        }
        if (vibrator == null || !vibrator.hasVibrator()) {
            return false;
        }
        int strength = getTouchpadHapticStrength();
        if (strength == 0) {
            return true;
        }
        boolean drag = "drag".equals(effect);
        int amplitude = vibrator.hasAmplitudeControl()
                ? Math.max(1, Math.min(255, Math.round(strength * (drag ? 3.6f : 2.54f))))
                : VibrationEffect.DEFAULT_AMPLITUDE;
        vibrator.vibrate(VibrationEffect.createOneShot(drag ? 20L : 12L, amplitude));
        return true;
    }

    private int getTouchpadHapticStrength() {
        int stored = getSharedPreferences(TOUCHPAD_HAPTIC_PREFS, MODE_PRIVATE)
                .getInt(TOUCHPAD_HAPTIC_STRENGTH, 50);
        return Math.max(0, Math.min(100, stored));
    }

    private boolean setTouchpadHapticStrength(int strength) {
        if (strength < 0 || strength > 100) {
            return false;
        }
        getSharedPreferences(TOUCHPAD_HAPTIC_PREFS, MODE_PRIVATE).edit()
                .putInt(TOUCHPAD_HAPTIC_STRENGTH, strength).apply();
        return true;
    }

    private final class ObserverBridge {
        @JavascriptInterface
        public String getTouchpadInputDiagnosticsJson() {
            // Counts only; no coordinates, pointer identities or content leave the UI.
            return "{\"downs\":" + touchpadRawDowns
                    + ",\"pointerDowns\":" + touchpadRawPointerDowns
                    + ",\"cancels\":" + touchpadRawCancels
                    + ",\"maxPointers\":" + touchpadRawMaxPointers + "}";
        }

        @JavascriptInterface
        public boolean openOfficeDisplay(String peer) {
            if (binder == null) return false;
            handler.post(() -> {
                AudioNodeService.NodeBinder owner = binder;
                if (owner == null || isFinishing() || isDestroyed()) return;
                if (officeDisplay != null) officeDisplay.close();
                officeDisplay = new OfficeDisplaySession(MainActivity.this, owner.displayRuntime());
                officeDisplay.choose(peer);
            });
            return true;
        }

        @JavascriptInterface
        public boolean setTouchpadImmersive(boolean active) {
            handler.post(() -> MainActivity.this.setTouchpadImmersive(active));
            return true;
        }

        @JavascriptInterface
        public boolean setCameraPowerSaving(boolean active) {
            handler.post(() -> {
                if (isDestroyed() || isFinishing()) return;
                WindowManager.LayoutParams attributes = getWindow().getAttributes();
                attributes.screenBrightness = active ? WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_OFF : WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE;
                getWindow().setAttributes(attributes);
                if (active) {
                    getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                } else if (touchpadImmersive) {
                    getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                }
            });
            return true;
        }

        @JavascriptInterface
        public boolean performTouchpadHaptic(String effect) {
            return MainActivity.this.performTouchpadHaptic(effect);
        }

        @JavascriptInterface
        public int getTouchpadHapticStrength() {
            return MainActivity.this.getTouchpadHapticStrength();
        }

        @JavascriptInterface
        public boolean setTouchpadHapticStrength(int strength) {
            return MainActivity.this.setTouchpadHapticStrength(strength);
        }

        @JavascriptInterface
        public String getGamepadLayout() {
            return getSharedPreferences("capyio-gamepad-layout", MODE_PRIVATE)
                    .getString("v1", "null");
        }

        @JavascriptInterface
        public String getGamepadMotionSettings() {
            AudioNodeService.NodeBinder current = binder;
            if (current == null) return "null";
            return "{\"enabled\":" + current.gamepadMotionEnabled()
                    + ",\"available\":" + current.gamepadMotionAvailable()
                    + ",\"calibrated\":" + current.gamepadGyroCalibrated()
                    + ",\"deadzone\":" + getSharedPreferences("capyio-gamepad", MODE_PRIVATE).getInt("deadzone", 0)
                    + ",\"gyroPercent\":" + getSharedPreferences("capyio-gamepad", MODE_PRIVATE).getInt("gyro-percent", 100)
                    + ",\"independentActive\":"
                    + (current.imuLifecycle().state() == dev.capyio.android.contract.CapabilityLifecycleState.ACTIVE)
                    + "}";
        }

        @JavascriptInterface
        public boolean calibrateGamepadGyro() {
            AudioNodeService.NodeBinder current = binder;
            return current != null && current.calibrateGamepadGyro();
        }

        @JavascriptInterface
        public String getScreenOrientationLock() {
            return savedScreenOrientationMode();
        }

        @JavascriptInterface
        public boolean setScreenOrientationLock(String mode) {
            if (!isValidScreenOrientationMode(mode)) return false;
            boolean saved = getSharedPreferences(UI_PREFS, MODE_PRIVATE)
                    .edit().putString(SCREEN_ORIENTATION_KEY, mode).commit();
            if (!saved) return false;
            handler.post(() -> {
                if (!isFinishing() && !isDestroyed()) applyScreenOrientationLock(mode);
            });
            return true;
        }

        @JavascriptInterface
        public boolean setGamepadTuning(int deadzone, int gyro) {
            AudioNodeService.NodeBinder current = binder;
            return current != null && current.setGamepadTuning(deadzone, gyro);
        }

        @JavascriptInterface
        public boolean setGamepadMotionEnabled(boolean enabled) {
            AudioNodeService.NodeBinder current = binder;
            return current != null && current.setGamepadMotionEnabled(enabled);
        }

        @JavascriptInterface
        public boolean setControllerMode(String mode) {
            AudioNodeService.NodeBinder current = binder;
            return current != null && current.setControllerMode(mode);
        }

        @JavascriptInterface
        public String getControllerUseJson() {
            AudioNodeService.NodeBinder current = binder;
            return current == null ? "null" : current.getControllerUseJson();
        }

        @JavascriptInterface
        public String getControllerPeersJson() {
            AudioNodeService.NodeBinder current = binder;
            return current == null ? "[]" : current.getControllerPeersJson();
        }

        @JavascriptInterface
        public String getAudioPeersJson() { AudioNodeService.NodeBinder current=binder;return current==null?"[]":current.getAudioPeersJson(); }
        @JavascriptInterface
        public String getCameraPeersJson() { AudioNodeService.NodeBinder current=binder;return current==null?"[]":current.getCameraPeersJson(); }
        @JavascriptInterface
        public String getCameraUseJson() { AudioNodeService.NodeBinder current=binder;return current==null?"{\"status\":\"idle\"}":current.getCameraUseJson(); }
        @JavascriptInterface
        public String getDisplayPeersJson() {return "[]";}
        @JavascriptInterface
        public String getDisplayUseJson() {AudioNodeService.NodeBinder current=binder;return current==null?"null":OfficeDisplaySession.state(current.displayRuntime());}
        @JavascriptInterface
        public boolean startDisplayUse(String peer,int width,int height,int refreshMillihertz,int bitrateKbps,boolean automatic) {if (binder==null || !AndroidDisplayUseModule.valid(peer,automatic?0:width,automatic?0:height,automatic?0:refreshMillihertz)) return false;
            handler.post(() -> {AudioNodeService.NodeBinder owner=binder; if(owner==null || isFinishing() || isDestroyed())return;
                if(officeDisplay!=null) officeDisplay.close();
                officeDisplay=new OfficeDisplaySession(MainActivity.this,owner.displayRuntime());
                officeDisplay.open(peer,automatic?0:width,automatic?0:height,automatic?0:refreshMillihertz,false);
            }); return true;}
        @JavascriptInterface
        public boolean stopDisplayUse() {
            if (binder == null) return false;
            handler.post(MainActivity.this::stopOfficeDisplay);
            return true;
        }
        @JavascriptInterface
        public void setTouchpadSurfaceVisible(boolean visible) {
            handler.post(() -> {
                touchpadSurfaceVisible = visible && uiInputActive;
                updateTouchpadBack();
            });
        }
        @JavascriptInterface
        public String startTouchpadUse(String peer) {
            AudioNodeService.NodeBinder current = binder;
            if (!uiInputActive || current == null) return "Android 节点未就绪";
            String error = current.startTouchpadUse(peer);
            if (error.isEmpty()) {
                tabletTouchpadOpen = true;
                handler.post(() -> {
                    if (tabletTouchpadOpen && !uiInputActive) touchpadBack();
                    else updateTouchpadBack();
                });
            }
            return error;
        }
        @JavascriptInterface
        public String stopTouchpadUse() {
            tabletTouchpadOpen = false;
            handler.post(MainActivity.this::updateTouchpadBack);
            AudioNodeService.NodeBinder current = binder;
            return current == null ? "节点未连接" : current.stopTouchpadUse();
        }
        @JavascriptInterface
        public String touchpadUseStatus() {
            AudioNodeService.NodeBinder current = binder;
            return current == null ? "节点未连接" : current.touchpadUseStatus();
        }
        @JavascriptInterface
        public boolean startCameraUse(String peer) {AudioNodeService.NodeBinder current=binder;return current!=null&&current.startCameraUse(peer);}
        @JavascriptInterface
        public boolean stopCameraUse() {AudioNodeService.NodeBinder current=binder;return current!=null&&current.stopCameraUse();}
        @JavascriptInterface
        public String getAudioUsesJson() { AudioNodeService.NodeBinder current=binder;return current==null?"[]":current.getAudioUsesJson(); }
        @JavascriptInterface
        public boolean startAudioUse(String peer,String direction) { AudioNodeService.NodeBinder current=binder;return current!=null&&current.startAudioUse(peer,direction); }
        @JavascriptInterface
        public boolean setMix(String route, double gain, boolean muted) {
            AudioNodeService.NodeBinder current = binder;
            return current != null && current.setMix(route, gain, muted);
        }
        @JavascriptInterface
        public boolean audioSelfCheck(String route,String request,boolean cancel) {AudioNodeService.NodeBinder current=binder;return current!=null&&current.audioSelfCheck(route,request,cancel);}
        @JavascriptInterface
        public boolean stopAudioUse(String direction, String routeId) { AudioNodeService.NodeBinder current=binder;return current!=null&&current.stopAudioUse(direction, routeId); }

        @JavascriptInterface
        public boolean startControllerUse(String peerNodeId, String mode) {
            AudioNodeService.NodeBinder current = binder;
            return current != null && current.startControllerUse(peerNodeId, mode);
        }

        @JavascriptInterface
        public boolean stopControllerUse() {
            AudioNodeService.NodeBinder current = binder;
            return current != null && current.stopControllerUse();
        }

        @JavascriptInterface
        public String getHapticsSettings() {
            AudioNodeService.NodeBinder current = binder;
            if (current == null) return "null";
            return "{\"strength\":" + current.hapticsStrength()
                    + ",\"available\":" + current.hapticsAvailable()
                    + ",\"executedFrames\":" + current.hapticsExecutedFrames()
                    + ",\"rumbleCount\":" + current.hapticsRumbleCount()
                    + ",\"networkActive\":" + current.hapticsNetworkActive() + "}";
        }

        @JavascriptInterface
        public boolean syncClipboard(String peer){var node=binder;return node!=null && node.syncClipboard(peer);}
        @JavascriptInterface
        public boolean getClipboardEnabled(String peer){var node=binder;return node!=null && node.clipboardEnabled(peer);}
        @JavascriptInterface
        public boolean setClipboardEnabled(String peer,boolean enabled){var node=binder;return node!=null && node.setClipboardEnabled(peer,enabled);}
        @JavascriptInterface
        public int getTouchpadOptions(){AudioNodeService.NodeBinder current=binder;return current==null?-1:current.touchpadOptions();}
        @JavascriptInterface
        public boolean setTouchpadOptions(int options){AudioNodeService.NodeBinder current=binder;return current!=null && current.setTouchpadOptions(options);}
        @JavascriptInterface
        public boolean setHapticsStrength(int percent) {
            AudioNodeService.NodeBinder current = binder;
            return current != null && current.setHapticsStrength(percent);
        }

        @JavascriptInterface
        public boolean saveGamepadLayout(String layout) {
            if (layout == null || layout.length() > 2048) return false;
            // A single private presentation preference, never a path or command.
            return getSharedPreferences("capyio-gamepad-layout", MODE_PRIVATE)
                    .edit().putString("v1", layout).commit();
        }


        @JavascriptInterface
        public String getDiagnosticsJson() {
            try {
                org.json.JSONObject result = new org.json.JSONObject();
                result.put("backend", "Android Node");
                result.put("version", BuildConfig.VERSION_NAME + " (" + BuildConfig.VERSION_CODE + ")");
                result.put("revision", BuildConfig.SOURCE_REVISION);
                result.put("builtAt", BuildConfig.BUILT_AT);
                org.json.JSONArray checks = new org.json.JSONArray();
                checks.put(new org.json.JSONObject()
                        .put("label", "Node 服务")
                        .put("detail", binder == null ? "界面尚未绑定服务" : "界面已绑定；不代表远端连接或数据传输成功"));
                checks.put(new org.json.JSONObject()
                        .put("label", "Android 系统")
                        .put("detail", "Android " + Build.VERSION.RELEASE));
                result.put("checks", checks);
                org.json.JSONObject readiness = new org.json.JSONObject();
                readiness.put("schemaVersion", 1);
                readiness.put("identity", new org.json.JSONObject()
                        .put("applicationId", BuildConfig.APPLICATION_ID)
                        .put("version", BuildConfig.VERSION_NAME + " (" + BuildConfig.VERSION_CODE + ")")
                        .put("revision", BuildConfig.SOURCE_REVISION)
                        .put("builtAt", BuildConfig.BUILT_AT)
                        .put("processId", android.os.Process.myPid()));
                org.json.JSONArray conditions = new org.json.JSONArray();
                conditions.put(readinessCheck("node-service", "本机节点服务", binder != null ? "ready" : "blocked",
                        binder != null ? "界面已绑定节点服务；不代表对端连接或媒体已运行。" : "界面尚未连接节点服务，请返回应用前台后重新检查。", "refresh"));
                boolean microphone = checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED;
                boolean camera = checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED;
                conditions.put(readinessCheck("microphone-permission", "系统麦克风权限", microphone ? "ready" : "blocked",
                        microphone ? "系统已允许本应用录音；每次资源使用仍需 CapyIO 授权。" : "未获得系统麦克风权限，尚不能录音。请打开当前应用权限设置允许麦克风，返回后重新检查；配对或资源允许不能代替系统权限。", "permissions"));
                conditions.put(readinessCheck("camera-permission", "系统摄像头权限", camera ? "ready" : "blocked",
                        camera ? "系统已允许本应用使用摄像头；不会因检查而打开摄像头。" : "使用相机前请在当前应用的系统权限设置中允许摄像头。", "permissions"));
                conditions.put(readinessCheck("notification-permission", "前台服务通知", notificationPermissionGranted() ? "ready" : "warning",
                        notificationPermissionGranted() ? "系统通知权限满足当前版本要求。" : "通知权限未满足，后台共享提示可能受限；请在当前应用设置中检查。", "permissions"));
                conditions.put(readinessCheck("application-channel", "当前安装包", "ready",
                        "当前包名：" + BuildConfig.APPLICATION_ID, "refresh"));
                readiness.put("checks", conditions);
                result.put("readiness", readiness);
                return result.toString();
            } catch (org.json.JSONException error) {
                return "{}";
            }
        }

        private org.json.JSONObject readinessCheck(String id, String label, String state,
                String detail, String action) throws org.json.JSONException {
            return new org.json.JSONObject().put("id", id).put("label", label)
                    .put("state", state).put("detail", detail).put("action", action);
        }

        @JavascriptInterface
        public boolean accessibilityKvmEnabled() {
            return "ready".equals(accessibilityKvmState());
        }

        @JavascriptInterface
        public String accessibilityKvmState() {
            return CapyAccessibilityKvmService.serviceState(MainActivity.this);
        }

        @JavascriptInterface
        public boolean openAccessibilitySettings() {
            Intent settings = new Intent(android.provider.Settings.ACTION_ACCESSIBILITY_SETTINGS);
            if (android.os.Build.VERSION.SDK_INT < 33) return false;
            handler.post(() -> {
                if (isFinishing() || isDestroyed()) return;
                try {
                    startActivity(settings);
                } catch (android.content.ActivityNotFoundException unavailable) {
                    Toast.makeText(MainActivity.this, "无法打开无障碍设置", Toast.LENGTH_SHORT).show();
                }
            });
            return true;
        }

        @JavascriptInterface
        public boolean openDeviceSettings() {
            handler.post(() -> {
                if (isDestroyed() || isFinishing()) return;
                try {
                    startActivity(new Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                            android.net.Uri.parse("package:" + getPackageName())));
                } catch (RuntimeException unavailable) {
                    Toast.makeText(MainActivity.this, "无法打开本应用设置，请在系统设置中找到当前包名对应的 CapyIO", Toast.LENGTH_LONG).show();
                }
            });
            return true;
        }

        @JavascriptInterface
        public boolean openNativeDiagnostics() {
            handler.post(MainActivity.this::hideSharedUi);
            return true;
        }

        @JavascriptInterface
        public String getSnapshotJson() {
            AudioNodeService.NodeBinder current = binder;
            if (current == null) {
                return AndroidUiSnapshotJson.encodeDisconnected(
                        Build.VERSION.RELEASE,
                        BuildConfig.VERSION_NAME);
            }
            return AndroidUiSnapshotJson.encode(
                    current.capabilityCatalog(),
                    Build.VERSION.RELEASE,
                    BuildConfig.VERSION_NAME,
                    current.selectedSharedCapabilityIds(),
                    current.pairingStoreState(),
                    current.pairedPeerCount(),
                    current.discoveryAnnouncing(),
                    current.connectedPeerCount(),
                    current.controlListenPort());
        }

        @JavascriptInterface
        public String getRemoteCatalogJson() {
            AudioNodeService.NodeBinder current = binder;
            return current == null ? "{\"nodes\":[],\"capabilities\":[]}" : current.getRemoteCatalogJson();
        }

        @JavascriptInterface
        public String getResourceRequestsJson() {
            AudioNodeService.NodeBinder current = binder;
            return current == null ? "[]" : current.touchpadRequestsJson();
        }

        @JavascriptInterface
        public String getPairedPeersJson() {
            AudioNodeService.NodeBinder current = binder;
            return current == null ? "[]" : current.pairedPeerMetadataJson();
        }

        @JavascriptInterface
        public String getEnrollmentStatusJson() {
            AudioNodeService.NodeBinder current = binder;
            return current == null ? "{\"phase\":\"idle\",\"message\":\"节点服务尚未就绪\"}" : current.enrollmentStatusJson();
        }

        @JavascriptInterface
        public String getEnrollmentAddressesJson() {
            return AndroidNativeControlListener.interfaces();
        }

        @JavascriptInterface
        public String enrollmentActionJson(String request) {
            AudioNodeService.NodeBinder current = binder;
            return current == null ? AndroidFilelessPairing.errorStatus("节点服务尚未就绪") : current.enrollmentActionJson(request);
        }

        @JavascriptInterface
        public String meshCommand(String request) {
            AudioNodeService.NodeBinder current = binder;
            return current == null ? "{\"error\":\"节点服务尚未就绪\"}" : current.meshCommand(request);
        }
        @JavascriptInterface
        public String meshStatus() {
            AudioNodeService.NodeBinder current = binder;
            return current == null ? "{}" : current.meshStatus();
        }

        @JavascriptInterface
        public String getControlConnectionFailure() {
            AudioNodeService.NodeBinder current = binder;
            return current == null ? "节点服务未就绪" : current.controlConnectionFailure();
        }

        @JavascriptInterface
        public boolean resolveResourceRequest(String routeId, boolean allow) {
            AudioNodeService.NodeBinder current = binder;
            return current != null && routeId != null && routeId.length() == 36
                    && current.resolveTouchpadRequest(routeId, allow);
        }

        @JavascriptInterface
        public boolean resolveResourceRequestRemembered(String routeId, boolean allow, boolean remember) {
            AudioNodeService.NodeBinder current = binder;
            return current != null && routeId != null && routeId.length() == 36
                    && current.resolveTouchpadRequestRemembered(routeId, allow, remember);
        }

        @JavascriptInterface
        public boolean clearRememberedResourcePermissions() {
            AudioNodeService.NodeBinder current = binder;
            return current != null && current.clearRememberedTouchpadPermissions();
        }

        @JavascriptInterface
        public boolean setLocalCapabilityShared(String capabilityId, boolean selected) {
            AudioNodeService.NodeBinder current = binder;
            return current != null && current.setLocalCapabilityShared(capabilityId, selected);
        }

        @JavascriptInterface
        public boolean getBackgroundWaitingEnabled() {
            return AudioNodeService.backgroundWaitingPreference(MainActivity.this);
        }

        @JavascriptInterface
        public boolean setBackgroundWaitingEnabled(boolean enabled) {
            AudioNodeService.NodeBinder current = binder;
            return current != null && current.setBackgroundWaitingEnabled(enabled);
        }

        @JavascriptInterface
        public String getQuickActionsJson() {
            AudioNodeService.NodeBinder current = binder;
            if (current == null) {
                return "[]";
            }
            return AndroidUiSnapshotJson.encodeQuickActions(
                    current.snapshot(),
                    requiredPermissionsGranted(AudioCapabilityKind.MICROPHONE_SOURCE),
                    requiredPermissionsGranted(AudioCapabilityKind.SPEAKER_SINK),
                    current.cameraLifecycle(),
                    cameraPermissionsGranted(),
                    current.imuLifecycle(),
                    current.gamepadLifecycle(),
                    current.touchpadLifecycle(),
                    current.hapticsLifecycle());
        }

        @JavascriptInterface
        public String getAudioStateJson() {
            AudioNodeService.NodeBinder current = binder;
            if (current == null) {
                return "";
            }
            return AndroidUiSnapshotJson.encodeAudioState(
                    current.snapshot(),
                    requiredPermissionsGranted(AudioCapabilityKind.MICROPHONE_SOURCE),
                    requiredPermissionsGranted(AudioCapabilityKind.SPEAKER_SINK));
        }

        @JavascriptInterface
        public boolean configureAudioPeer(String direction, String host, int localPort, int peerPort,
                boolean trustedLabConfirmed) {
            AudioNodeService.NodeBinder current = binder;
            return current != null && current.configureAudioPeer(
                    direction, host, localPort, peerPort, trustedLabConfirmed);
        }

        @JavascriptInterface
        public String getAudioPeerSettingsJson(String direction) {
            AudioNodeService.NodeBinder current = binder;
            return current == null ? "" : current.audioPeerSettingsJson(direction);
        }

        @JavascriptInterface
        public String getCameraSettingsJson() {
            return UnifiedCameraNodeFacade.settingsJson(cameraPermissionsGranted());
        }

        @JavascriptInterface
        public boolean refreshCameraSources() {
            if (!cameraPermissionsGranted()) {
                return false;
            }
            boolean accepted = UnifiedCameraNodeFacade.refreshSources(MainActivity.this);
            dispatchSharedUiState();
            return accepted;
        }

        @JavascriptInterface
        public boolean selectCameraSource(String sourceKey) {
            boolean accepted = UnifiedCameraNodeFacade.selectSource(sourceKey);
            if (accepted) {
                dispatchSharedUiState();
            }
            return accepted;
        }

        @JavascriptInterface
        public boolean selectCameraQuality(String quality) {
            boolean accepted = UnifiedCameraNodeFacade.selectQuality(quality);
            if (accepted) {
                dispatchSharedUiState();
            }
            return accepted;
        }

        @JavascriptInterface
        public String getGamepadStateJson() {
            AudioNodeService.NodeBinder current = binder;
            if (current == null) {
                return "";
            }
            return AndroidUiSnapshotJson.encodeGamepadState(
                    current.gamepadLifecycle(),
                    current.gamepadControls(),
                    current.controllerRouteEndpoint(),
                    current.controllerRouteRunning(),
                    current.controllerRouteProblemCode());
        }

        @JavascriptInterface
        public boolean configureControllerRoute(String host, int port, String token) {
            // Older WebViews can request a plaintext endpoint. Require the paired Route instead.
            return false;
        }

        @JavascriptInterface
        public synchronized boolean updateGamepad(
                String kind, String target, int x, int y, boolean pressed) {
            AudioNodeService.NodeBinder current = binder;
            if (current == null || !uiInputActive) {
                return false;
            }
            CapabilityLifecycleSnapshot lifecycle = current.gamepadLifecycle();
            if (lifecycle.state() != CapabilityLifecycleState.ACTIVE) {
                // Stopping the Route already neutralized controls. A view-unmount
                // reset is idempotent, not a failed attempt to send new input.
                return "reset".equals(kind);
            }
            GamepadControlsSnapshot next = AndroidGamepadUiCommand.apply(
                    kind, target, x, y, pressed, current.gamepadControls());
            return next != null && current.submitGamepad(lifecycle.generation(), next);
        }

        @JavascriptInterface
        public String getTouchpadStateJson() {
            AudioNodeService.NodeBinder current = binder;
            if (current == null) {
                return "";
            }
            return AndroidUiSnapshotJson.encodeTouchpadState(
                    current.touchpadLifecycle(), current.touchpadControls());
        }

        @JavascriptInterface
        public synchronized boolean updateTouchpad(String encodedContacts) {
            AudioNodeService.NodeBinder current = binder;
            if (current == null || !uiInputActive) {
                return false;
            }
            CapabilityLifecycleSnapshot lifecycle = current.touchpadLifecycle();
            if (lifecycle.state() != CapabilityLifecycleState.ACTIVE) {
                return false;
            }
            List<TouchpadContactSnapshot> contacts =
                    AndroidTouchpadUiFrame.parse(encodedContacts);
            return contacts != null
                    && current.submitTouchpad(lifecycle.generation(), contacts);
        }

        @JavascriptInterface
        public boolean invokeQuickAction(String actionId, String operation) {
            AudioNodeService.NodeBinder current = binder;
            if (current == null) {
                return false;
            }
            if (AndroidCameraCommand.ACTION_ID.equals(actionId)) {
                AndroidCameraCommand cameraCommand = AndroidCameraCommand.parse(
                        actionId, operation, current.cameraLifecycle().state());
                if (cameraCommand == null) {
                    return false;
                }
                handler.post(() -> {
                    if (cameraCommand.operation() == AndroidCameraCommand.Operation.STOP) {
                        UnifiedCameraNodeFacade.stop(MainActivity.this);
                    } else {
                        requestStartCamera();
                    }
                });
                return true;
            }
            AudioNodeSnapshot audio = current.snapshot();
            AudioCapabilitySnapshot audioCapability;
            if ("capyio.quick-action.android-microphone".equals(actionId)) {
                audioCapability = audio.microphone();
            } else if ("capyio.quick-action.android-speaker".equals(actionId)) {
                audioCapability = audio.speaker();
            } else {
                audioCapability = null;
            }
            if (audioCapability != null) {
                AndroidAudioCommand audioCommand = AndroidAudioCommand.parse(
                        actionId, operation, audioCapability.state());
                if (audioCommand == null) {
                    return false;
                }
                handler.post(() -> {
                    if (audioCommand.operation() == AndroidAudioCommand.Operation.STOP) {
                        if (audioCommand.target() == AudioCapabilityKind.MICROPHONE_SOURCE) {
                            AudioNodeService.stopMicrophone(MainActivity.this);
                        } else {
                            AudioNodeService.stopSpeaker(MainActivity.this);
                        }
                    } else {
                        requestStart(audioCommand.target());
                    }
                });
                return true;
            }
            CapabilityLifecycleSnapshot lifecycle;
            if ("capyio.quick-action.android-imu".equals(actionId)) {
                lifecycle = current.imuLifecycle();
            } else if ("capyio.quick-action.android-gamepad".equals(actionId)) {
                lifecycle = current.gamepadLifecycle();
            } else if ("capyio.quick-action.android-touchpad".equals(actionId)) {
                lifecycle = current.touchpadLifecycle();
            } else if ("capyio.quick-action.android-haptics".equals(actionId)) {
                lifecycle = current.hapticsLifecycle();
            } else {
                return false;
            }
            if ("capyio.quick-action.android-touchpad".equals(actionId)) {
                if (!"stop".equals(operation)
                        || (lifecycle.state() != CapabilityLifecycleState.ACTIVE
                        && lifecycle.state() != CapabilityLifecycleState.STARTING
                        && lifecycle.state() != CapabilityLifecycleState.FAILED)) {
                    return false;
                }
                current.stopTouchpad();
                return true;
            }
            AndroidCapabilityCommand command = AndroidCapabilityCommand.parse(
                    actionId,
                    operation,
                    lifecycle.state());
            if (command == null) {
                return false;
            }
            switch (command.target()) {
                case IMU -> {
                    if (command.operation() == AndroidCapabilityCommand.Operation.STOP) {
                        current.stopImu();
                    } else {
                        handler.post(() -> requestStartConnectedDevice(command.target()));
                    }
                }
                case GAMEPAD -> {
                    if (command.operation() == AndroidCapabilityCommand.Operation.STOP) {
                        current.stopGamepad();
                    } else {
                        handler.post(() -> requestStartConnectedDevice(command.target()));
                    }
                }
                case TOUCHPAD -> { return false; }
                case HAPTICS -> {
                    if (command.operation() == AndroidCapabilityCommand.Operation.STOP) {
                        current.stopHaptics();
                    } else {
                        handler.post(() -> requestStartConnectedDevice(command.target()));
                    }
                }
            }
            return true;
        }
    }

    private String savedScreenOrientationMode() {
        String mode = getSharedPreferences(UI_PREFS, MODE_PRIVATE)
                .getString(SCREEN_ORIENTATION_KEY, "auto");
        return isValidScreenOrientationMode(mode) ? mode : "auto";
    }

    private static boolean isValidScreenOrientationMode(String mode) {
        return "auto".equals(mode)
                || "locked".equals(mode)
                || "landscape".equals(mode)
                || "reverse_landscape".equals(mode)
                || "sensor_landscape".equals(mode);
    }

    private void applyScreenOrientationLock(String mode) {
        int requested = switch (mode) {
            case "locked" -> ActivityInfo.SCREEN_ORIENTATION_LOCKED;
            case "landscape" -> ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE;
            case "reverse_landscape" -> ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE;
            case "sensor_landscape" -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE;
            default -> ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
        };
        setRequestedOrientation(requested);
    }

    private static final class CapabilityViews {
        private final TextView state;
        private final TextView format;
        private final TextView frames;
        private final TextView problem;
        private final Button start;
        private final Button stop;

        private CapabilityViews(
                TextView state,
                TextView format,
                TextView frames,
                TextView problem,
                Button start,
                Button stop) {
            this.state = state;
            this.format = format;
            this.frames = frames;
            this.problem = problem;
            this.start = start;
            this.stop = stop;
        }
    }
}
