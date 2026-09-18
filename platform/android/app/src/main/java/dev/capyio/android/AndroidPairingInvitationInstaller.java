package dev.capyio.android;

import android.content.Context;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.Arrays;

/** Imports a target-bound invitation without exposing credentials to WebView JavaScript. */
final class AndroidPairingInvitationInstaller {
    private static final int MAX_INVITATION_BYTES = 131_100;

    private AndroidPairingInvitationInstaller() {}

    static int install(Context context, InputStream input) throws IOException {
        String localNodeId = NodeIdentityStore.loadOrCreate(context);
        byte[] invitation = readBounded(input);
        byte[] credential = null;
        String handle = null;
        AndroidCredentialStore credentialStore = new AndroidCredentialStore(context);
        try {
            byte[] directory = AndroidNativePairingDirectory.invitationDirectory(
                    localNodeId, invitation);
            credential = AndroidNativePairingDirectory.invitationCredential(
                    localNodeId, invitation);
            AndroidPairingDirectoryStore directoryStore =
                    new AndroidPairingDirectoryStore(context, localNodeId);
            String[] handles = directoryStore.activeCredentialHandles(directory);
            if (handles.length != 1) {
                throw new IllegalArgumentException(
                        "initial invitation must contain exactly one active peer");
            }
            handle = handles[0];
            credentialStore.put(handle, credential);
            try {
                directoryStore.commit(directory);
            } catch (IOException | RuntimeException commitFailure) {
                try {
                    credentialStore.remove(handle);
                } catch (AndroidCredentialStore.CredentialStoreException ignored) {
                    commitFailure.addSuppressed(ignored);
                }
                throw commitFailure;
            }
            return directoryStore.peerCount(directory);
        } catch (AndroidCredentialStore.CredentialStoreException error) {
            throw new IOException("pairing credential could not be stored", error);
        } finally {
            Arrays.fill(invitation, (byte) 0);
            if (credential != null) Arrays.fill(credential, (byte) 0);
        }
    }

    private static byte[] readBounded(InputStream input) throws IOException {
        if (input == null) throw new IOException("pairing invitation is unavailable");
        ByteArrayOutputStream output = new ByteArrayOutputStream();
        byte[] buffer = new byte[4096];
        int total = 0;
        while (true) {
            int read = input.read(buffer);
            if (read == -1) break;
            total += read;
            if (total > MAX_INVITATION_BYTES) {
                throw new IOException("pairing invitation exceeds its bound");
            }
            output.write(buffer, 0, read);
        }
        return output.toByteArray();
    }
}
