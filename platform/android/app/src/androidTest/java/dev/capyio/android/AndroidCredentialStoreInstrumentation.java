package dev.capyio.android;

import android.app.Activity;
import android.app.Instrumentation;
import android.os.Bundle;

import java.io.File;
import java.io.FileOutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Arrays;

/** Dependency-free device gate for the Android Keystore credential boundary. */
public final class AndroidCredentialStoreInstrumentation extends Instrumentation {
    private static final String HANDLE = "android-keystore:"
            + "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    @Override
    public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override
    public void onStart() {
        Bundle result = new Bundle();
        try {
            roundTripReplacementTamperAndRemoval();
            boundsAndClosedHandleShape();
            result.putString("stream", "Android credential store device gate: PASS\n");
            finish(Activity.RESULT_OK, result);
        } catch (Throwable failure) {
            result.putString("stream", "Android credential store device gate: FAIL: "
                    + failure.getClass().getSimpleName() + ": " + failure.getMessage() + "\n");
            finish(Activity.RESULT_CANCELED, result);
        }
    }

    private void roundTripReplacementTamperAndRemoval() throws Exception {
        AndroidCredentialStore store = new AndroidCredentialStore(getTargetContext());
        store.remove(HANDLE);
        try {
            store.put(HANDLE, "first generation".getBytes(StandardCharsets.UTF_8));
            requireEquals("first generation", new String(store.load(HANDLE), StandardCharsets.UTF_8));

            store.put(HANDLE, "second generation".getBytes(StandardCharsets.UTF_8));
            requireEquals("second generation", new String(store.load(HANDLE), StandardCharsets.UTF_8));

            File file = credentialFile();
            byte[] protectedBytes = Files.readAllBytes(file.toPath());
            protectedBytes[protectedBytes.length - 1] ^= 1;
            try (FileOutputStream output = new FileOutputStream(file, false)) {
                output.write(protectedBytes);
                output.getFD().sync();
            }
            try {
                store.load(HANDLE);
                throw new AssertionError("modified protected bytes must fail closed");
            } catch (AndroidCredentialStore.CredentialStoreException expected) {
                requireEquals("credential recovery failed", expected.getMessage());
            }
        } finally {
            store.remove(HANDLE);
        }
        require(!credentialFile().exists(), "credential file must be removed");
    }

    private void boundsAndClosedHandleShape() throws Exception {
        AndroidCredentialStore store = new AndroidCredentialStore(getTargetContext());
        for (String handle : Arrays.asList(
                "other:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "android-keystore:short",
                "android-keystore:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                "android-keystore:gggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggg")) {
            try {
                store.load(handle);
                throw new AssertionError("invalid handle must be rejected");
            } catch (AndroidCredentialStore.CredentialStoreException expected) {
                requireEquals("credential handle is unsupported", expected.getMessage());
            }
        }
        try {
            store.put(HANDLE, new byte[65_537]);
            throw new AssertionError("oversized credential must be rejected");
        } catch (AndroidCredentialStore.CredentialStoreException expected) {
            requireEquals("credential size is invalid", expected.getMessage());
        }
    }

    private File credentialFile() {
        return new File(getTargetContext().getNoBackupFilesDir(),
                "pairing/credentials-v1/"
                        + HANDLE.substring("android-keystore:".length()) + ".aksv1");
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    private static void requireEquals(String expected, String actual) {
        if (!expected.equals(actual)) {
            throw new AssertionError("expected <" + expected + "> but was <" + actual + ">");
        }
    }
}
