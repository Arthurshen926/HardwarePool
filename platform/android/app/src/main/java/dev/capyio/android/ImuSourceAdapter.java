package dev.capyio.android;

import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.os.SystemClock;
import android.view.Surface;
import java.util.function.IntSupplier;

/** Service-owned accelerometer and gyroscope registration boundary. */
final class ImuSourceAdapter implements SensorEventListener {
    static final String PROBLEM_HARDWARE = "CAPY.ANDROID.IMU_HARDWARE_MISSING";
    static final String PROBLEM_START = "CAPY.ANDROID.IMU_START_FAILED";

    private static final float MAX_GYRO_BIAS_RAD_S = 0.20f;
    private static final float INITIAL_STATIONARY_GYRO_LIMIT_RAD_S = 0.18f;
    private static final float STEADY_STATIONARY_GYRO_LIMIT_RAD_S = 0.045f;
    private static final float STATIONARY_GYRO_DELTA_RAD_S = 0.035f;
    private static final float STATIONARY_ACCEL_DELTA_M_S2 = 0.35f;
    private static final float MIN_GRAVITY_NORM_M_S2 = 8.5f;
    private static final float MAX_GRAVITY_NORM_M_S2 = 11.2f;
    private static final int FAST_SETTLE_PREREQ_SAMPLES = 6;
    private static final int FAST_CALIBRATION_SAMPLES = 32;
    private static final int STEADY_STATIONARY_SAMPLES = 80;
    private static final float FAST_BIAS_ALPHA = 0.20f;
    private static final float STEADY_BIAS_ALPHA = 0.015f;

    interface Listener {
        void onStarted(long generation);

        void onStopped(long generation);

        void onFailed(long generation, String problemCode);
    }

    record SampleSnapshot(
            long accelerationTimestampNanos,
            float accelerationX,
            float accelerationY,
            float accelerationZ,
            long angularVelocityTimestampNanos,
            float angularVelocityX,
            float angularVelocityY,
            float angularVelocityZ) {}

    private final SensorManager sensorManager;
    private final Sensor accelerometer;
    private final Sensor gyroscope;
    private final Listener listener;
    private final IntSupplier displayRotationSupplier;

    private volatile long activeGeneration;
    private final ImuSamplingUsers users = new ImuSamplingUsers();
    private volatile long samplingStartedNanos;
    private volatile String problemCode;
    private volatile long accelerationTimestampNanos;
    private volatile float accelerationX;
    private volatile float accelerationY;
    private volatile float accelerationZ;
    private volatile long angularVelocityTimestampNanos;
    private volatile float angularVelocityX;
    private volatile float angularVelocityY;
    private volatile float angularVelocityZ;

    private boolean hasRawAccel;
    private boolean accelStationary;
    private float lastRawAx;
    private float lastRawAy;
    private float lastRawAz;
    private boolean hasRawGyro;
    private float lastRawGx;
    private float lastRawGy;
    private float lastRawGz;
    private float biasX;
    private float biasY;
    private float biasZ;
    private int stationaryGyroCount;
    private int fastSamplesRemaining = FAST_CALIBRATION_SAMPLES;
    private volatile boolean calibrated;

    ImuSourceAdapter(SensorManager sensorManager, Listener listener) {
        this(sensorManager, listener, () -> Surface.ROTATION_0);
    }

    ImuSourceAdapter(
            SensorManager sensorManager,
            Listener listener,
            IntSupplier displayRotationSupplier) {
        this.sensorManager = sensorManager;
        this.listener = listener;
        this.displayRotationSupplier =
                displayRotationSupplier == null ? () -> Surface.ROTATION_0 : displayRotationSupplier;
        Sensor accelerationCandidate = null;
        Sensor gyroscopeCandidate = null;
        try {
            if (sensorManager != null) {
                accelerationCandidate = sensorManager.getDefaultSensor(Sensor.TYPE_ACCELEROMETER);
                gyroscopeCandidate = sensorManager.getDefaultSensor(Sensor.TYPE_GYROSCOPE);
            }
        } catch (RuntimeException unavailable) {
            // Start reports the bounded hardware problem through the lifecycle listener.
        }
        accelerometer = accelerationCandidate;
        gyroscope = gyroscopeCandidate;
    }

    synchronized void start(long generation) {
        if (ensureSampling()) {
            users.acquireIndependent();
            listener.onStarted(generation);
        } else {
            listener.onFailed(generation, problemCode);
        }
    }

    synchronized boolean startForGamepad() {
        if (!ensureSampling()) return false;
        users.acquireGamepad();
        return true;
    }

    synchronized void stopForGamepad() {
        users.releaseGamepad();
        stopIfUnused();
    }

    String problemCode() { return problemCode; }

    private boolean ensureSampling() {
        if (activeGeneration != 0) return true;
        if (sensorManager == null || accelerometer == null || gyroscope == null) {
            problemCode = PROBLEM_HARDWARE;
            return false;
        }
        try {
            clearSample();
            synchronized (this) {
                fastSamplesRemaining = Math.max(fastSamplesRemaining, 16);
            }
            samplingStartedNanos = SystemClock.elapsedRealtimeNanos();
            activeGeneration = 1;
            boolean accelerationRegistered = sensorManager.registerListener(
                    this, accelerometer, 5_000);
            boolean gyroscopeRegistered = sensorManager.registerListener(
                    this, gyroscope, 5_000);
            if (!accelerationRegistered || !gyroscopeRegistered) {
                activeGeneration = 0;
                unregisterSafely();
                clearSample();
                problemCode = PROBLEM_START;
                return false;
            }
            problemCode = null;
            return true;
        } catch (RuntimeException unavailable) {
            activeGeneration = 0;
            unregisterSafely();
            clearSample();
            problemCode = PROBLEM_START;
            return false;
        }
    }

    synchronized void stop(long generation) {
        users.releaseIndependent();
        stopIfUnused();
        listener.onStopped(generation);
    }

    private void stopIfUnused() {
        if (users.inUse()) return;
        activeGeneration = 0;
        unregisterSafely();
        clearSample();
    }

    private void clearSample() {
        accelerationTimestampNanos = angularVelocityTimestampNanos = 0;
        accelerationX = accelerationY = accelerationZ = 0;
        angularVelocityX = angularVelocityY = angularVelocityZ = 0;
        hasRawAccel = false;
        accelStationary = false;
        hasRawGyro = false;
        stationaryGyroCount = 0;
    }

    synchronized void requestCalibration() {
        biasX = biasY = biasZ = 0f;
        stationaryGyroCount = 0;
        fastSamplesRemaining = FAST_CALIBRATION_SAMPLES;
        calibrated = false;
    }

    boolean isCalibrated() {
        return calibrated;
    }

    static void mapSensorToScreen(int rotation, float sx, float sy, float sz, float[] out) {
        switch (rotation) {
            case Surface.ROTATION_90 -> {
                out[0] = -sy;
                out[1] = sx;
                out[2] = sz;
            }
            case Surface.ROTATION_180 -> {
                out[0] = -sx;
                out[1] = -sy;
                out[2] = sz;
            }
            case Surface.ROTATION_270 -> {
                out[0] = sy;
                out[1] = -sx;
                out[2] = sz;
            }
            default -> {
                out[0] = sx;
                out[1] = sy;
                out[2] = sz;
            }
        }
    }

    synchronized void processAccelerometer(long timestampNanos, float sx, float sy, float sz) {
        float normSq = sx * sx + sy * sy + sz * sz;
        boolean gravityOk = normSq >= MIN_GRAVITY_NORM_M_S2 * MIN_GRAVITY_NORM_M_S2
                && normSq <= MAX_GRAVITY_NORM_M_S2 * MAX_GRAVITY_NORM_M_S2;
        if (hasRawAccel) {
            float dx = Math.abs(sx - lastRawAx);
            float dy = Math.abs(sy - lastRawAy);
            float dz = Math.abs(sz - lastRawAz);
            accelStationary = gravityOk
                    && Math.max(dx, Math.max(dy, dz)) <= STATIONARY_ACCEL_DELTA_M_S2;
        } else {
            accelStationary = false;
        }
        lastRawAx = sx;
        lastRawAy = sy;
        lastRawAz = sz;
        hasRawAccel = true;

        float[] mapped = new float[3];
        mapSensorToScreen(safeDisplayRotation(), sx, sy, sz, mapped);
        accelerationX = mapped[0];
        accelerationY = mapped[1];
        accelerationZ = mapped[2];
        accelerationTimestampNanos = timestampNanos;
    }

    synchronized void processGyroscope(long timestampNanos, float sx, float sy, float sz) {
        boolean fastPhase = fastSamplesRemaining > 0;
        float magnitudeLimit = fastPhase
                ? INITIAL_STATIONARY_GYRO_LIMIT_RAD_S
                : STEADY_STATIONARY_GYRO_LIMIT_RAD_S;
        boolean rawClose = Math.abs(sx - biasX) <= magnitudeLimit
                && Math.abs(sy - biasY) <= magnitudeLimit
                && Math.abs(sz - biasZ) <= magnitudeLimit;
        boolean deltaOk = !hasRawGyro
                || Math.max(
                        Math.abs(sx - lastRawGx),
                        Math.max(Math.abs(sy - lastRawGy), Math.abs(sz - lastRawGz)))
                    <= STATIONARY_GYRO_DELTA_RAD_S;
        lastRawGx = sx;
        lastRawGy = sy;
        lastRawGz = sz;
        hasRawGyro = true;

        if (accelStationary && rawClose && deltaOk) {
            stationaryGyroCount++;
            if (fastPhase && stationaryGyroCount >= FAST_SETTLE_PREREQ_SAMPLES) {
                updateBias(sx, sy, sz, FAST_BIAS_ALPHA);
                fastSamplesRemaining--;
                if (fastSamplesRemaining == 0) calibrated = true;
            } else if (stationaryGyroCount >= STEADY_STATIONARY_SAMPLES) {
                updateBias(sx, sy, sz, STEADY_BIAS_ALPHA);
                calibrated = true;
            }
        } else {
            stationaryGyroCount = 0;
        }

        float[] mapped = new float[3];
        mapSensorToScreen(
                safeDisplayRotation(), sx - biasX, sy - biasY, sz - biasZ, mapped);
        angularVelocityX = mapped[0];
        angularVelocityY = mapped[1];
        angularVelocityZ = mapped[2];
        angularVelocityTimestampNanos = timestampNanos;
    }

    private void updateBias(float sx, float sy, float sz, float alpha) {
        biasX = clampBias(biasX + alpha * (sx - biasX));
        biasY = clampBias(biasY + alpha * (sy - biasY));
        biasZ = clampBias(biasZ + alpha * (sz - biasZ));
    }

    private static float clampBias(float value) {
        return Math.max(-MAX_GYRO_BIAS_RAD_S, Math.min(MAX_GYRO_BIAS_RAD_S, value));
    }

    private int safeDisplayRotation() {
        try {
            return displayRotationSupplier.getAsInt();
        } catch (RuntimeException unavailable) {
            return Surface.ROTATION_0;
        }
    }

    SampleSnapshot latestSample() {
        long now = SystemClock.elapsedRealtimeNanos();
        if (activeGeneration == 0 || accelerationTimestampNanos < samplingStartedNanos
                || angularVelocityTimestampNanos < samplingStartedNanos
                || now - accelerationTimestampNanos > 350_000_000L
                || now - angularVelocityTimestampNanos > 350_000_000L) {
            return new SampleSnapshot(0, 0, 0, 0, 0, 0, 0, 0);
        }
        return new SampleSnapshot(
                accelerationTimestampNanos,
                accelerationX,
                accelerationY,
                accelerationZ,
                angularVelocityTimestampNanos,
                angularVelocityX,
                angularVelocityY,
                angularVelocityZ);
    }

    @Override
    public void onSensorChanged(SensorEvent event) {
        if (activeGeneration == 0 || event.timestamp < samplingStartedNanos || event.values.length < 3) {
            return;
        }
        if (event.sensor.getType() == Sensor.TYPE_ACCELEROMETER) {
            processAccelerometer(event.timestamp, event.values[0], event.values[1], event.values[2]);
        } else if (event.sensor.getType() == Sensor.TYPE_GYROSCOPE) {
            processGyroscope(event.timestamp, event.values[0], event.values[1], event.values[2]);
        }
    }

    @Override
    public void onAccuracyChanged(Sensor sensor, int accuracy) {
        // Accuracy metadata will enter the typed IMU data plane in a later slice.
    }

    private void unregisterSafely() {
        try {
            if (sensorManager != null) {
                sensorManager.unregisterListener(this);
            }
        } catch (RuntimeException unavailable) {
            // Teardown remains idempotent even if the platform sensor service vanished.
        }
    }
}
