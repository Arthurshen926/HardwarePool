package dev.capyio.android;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import android.view.Surface;
import org.junit.Test;

public final class ImuSourceAdapterTest {
    @Test
    public void screenRotationPreservesRightHandedScreenFrameInPortraitAndLandscape() {
        float[] mapped = new float[3];
        // Flat on desk (gravity reaction +Z_sensor) stays +Z_screen regardless of UI rotation.
        for (int rotation : new int[] {
                Surface.ROTATION_0, Surface.ROTATION_90, Surface.ROTATION_180, Surface.ROTATION_270}) {
            ImuSourceAdapter.mapSensorToScreen(rotation, 0f, 0f, 9.81f, mapped);
            assertArrayEquals(new float[] {0f, 0f, 9.81f}, mapped, 0.001f);
        }

        // Upright along each screen edge yields +9.81 along +Ys.
        ImuSourceAdapter.mapSensorToScreen(Surface.ROTATION_0, 0f, 9.81f, 0f, mapped);
        assertArrayEquals(new float[] {0f, 9.81f, 0f}, mapped, 0.001f);

        ImuSourceAdapter.mapSensorToScreen(Surface.ROTATION_90, 9.81f, 0f, 0f, mapped);
        assertArrayEquals(new float[] {0f, 9.81f, 0f}, mapped, 0.001f);

        ImuSourceAdapter.mapSensorToScreen(Surface.ROTATION_180, 0f, -9.81f, 0f, mapped);
        assertArrayEquals(new float[] {0f, 9.81f, 0f}, mapped, 0.001f);

        ImuSourceAdapter.mapSensorToScreen(Surface.ROTATION_270, -9.81f, 0f, 0f, mapped);
        assertArrayEquals(new float[] {0f, 9.81f, 0f}, mapped, 0.001f);
    }

    @Test
    public void stationaryGyroZeroBiasConvergesWhileIntentionalMotionStaysUnabsorbed() {
        final int[] rotation = {Surface.ROTATION_90};
        ImuSourceAdapter adapter = new ImuSourceAdapter(
                null,
                new ImuSourceAdapter.Listener() {
                    @Override public void onStarted(long generation) {}
                    @Override public void onStopped(long generation) {}
                    @Override public void onFailed(long generation, String problemCode) {}
                },
                () -> rotation[0]);

        long timestamp = 1_000_000L;
        // Simulate flat tablet sitting still with gyro bias (0.04, -0.03, 0.02) rad/s.
        float[] mappedGyro = new float[3];
        for (int i = 0; i < 45; i++) {
            timestamp += 5_000_000L;
            adapter.processAccelerometer(timestamp, 0f, 0f, 9.80665f);
            adapter.processGyroscope(timestamp, 0.04f, -0.03f, 0.02f);
        }
        assertTrue(adapter.isCalibrated());

        // Intentional motion after calibration must not be absorbed into bias.
        timestamp += 5_000_000L;
        adapter.processAccelerometer(timestamp, 0f, 0f, 9.80665f);
        adapter.processGyroscope(timestamp, 0.84f, -0.03f, 0.02f);
        // Under ROTATION_90 (-sy, sx, sz): gx_raw corrected ~ 0.80 -> +Ys = 0.80, +Xs ~ 0.
        ImuSourceAdapter.mapSensorToScreen(rotation[0], 0.80f, 0f, 0f, mappedGyro);
        assertArrayEquals(new float[] {0f, 0.80f, 0f}, mappedGyro, 0.02f);

        // Manual recalibration resets prior bias and re-converges to a new offset when still.
        adapter.requestCalibration();
        assertFalse(adapter.isCalibrated());
        for (int i = 0; i < 45; i++) {
            timestamp += 5_000_000L;
            adapter.processAccelerometer(timestamp, 0f, 0f, 9.80665f);
            adapter.processGyroscope(timestamp, -0.05f, 0.02f, -0.01f);
        }
        assertTrue(adapter.isCalibrated());
    }
}
