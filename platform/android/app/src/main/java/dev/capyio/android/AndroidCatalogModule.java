package dev.capyio.android;

import android.content.SharedPreferences;
import android.os.Build;
import dev.capyio.android.contract.CapabilityCatalogSnapshot;
import dev.capyio.android.contract.CapabilityAvailability;
import dev.capyio.android.contract.CapabilityKind;
import dev.capyio.android.contract.CapabilityPortDirection;
import dev.capyio.android.contract.CapabilityPublicationProjection;
import java.util.HashSet;
import java.util.Set;
import java.util.function.Consumer;

/** Owns publication selection, persistence and catalog projection. */
final class AndroidCatalogModule {
    private final AndroidSharingSelection selection = new AndroidSharingSelection();
    private final SharedPreferences preferences;

    AndroidCatalogModule(SharedPreferences preferences) {
        this.preferences = preferences;
    }

    void restore(CapabilityCatalogSnapshot catalog) {
        // Preserve the previously automatic speaker publication once, then honor opt-outs.
        if (!preferences.getBoolean("speaker-publication-migrated", false)) {
            Set<String> migrated = new HashSet<>(
                    preferences.getStringSet("shared-capabilities", Set.of()));
            migrated.add(catalog.nodeId() + ":android.speaker");
            preferences.edit().putStringSet("shared-capabilities", migrated)
                    .putBoolean("speaker-publication-migrated", true).apply();
        }
        Set<String> saved = new HashSet<>(preferences.getStringSet("shared-capabilities", Set.of()));
        if (saved.remove(catalog.nodeId() + ":android.display")) {
            preferences.edit().putStringSet("shared-capabilities", saved).apply();
        }
        for (String id : saved) {
            selection.update(catalog, id, true);
        }
    }

    Set<String> selectedIds() {
        return selection.snapshot();
    }

    CapabilityCatalogSnapshot publication(CapabilityCatalogSnapshot catalog) {
        return automatic(catalog, selection.publicationCatalog(catalog));
    }

    private static CapabilityCatalogSnapshot automatic(
            CapabilityCatalogSnapshot inventory, CapabilityCatalogSnapshot selected) {
        var sources = new HashSet<String>();
        boolean gamepad = selected.capabilities().stream().anyMatch(cap -> cap.kind() == CapabilityKind.GAMEPAD);
        boolean speaker = selected.capabilities().stream().anyMatch(cap -> cap.kind() == CapabilityKind.SPEAKER);
        for (var capability : selected.capabilities()) {
            if (capability.ports().stream().anyMatch(port -> port.direction() == CapabilityPortDirection.SOURCE)) {
                sources.add(inventory.nodeId() + ":" + capability.capabilityKey());
            }
        }
        for (var capability : inventory.capabilities()) {
            boolean available = AndroidSharingSelection.isSelectable(capability)
                    && capability.availability() != CapabilityAvailability.PERMISSION_REQUIRED;
            if (available && (capability.kind() == CapabilityKind.CAMERA
                    || (gamepad && capability.kind() == CapabilityKind.IMU))) {
                sources.add(inventory.nodeId() + ":" + capability.capabilityKey());
            }
        }
        return CapabilityPublicationProjection.projectWithSpeakerSelection(inventory, sources, speaker);
    }

    String publicationJson(CapabilityCatalogSnapshot catalog) {
        return encode(publication(catalog));
    }

    static String encode(CapabilityCatalogSnapshot publication) {
        return AndroidCoreCatalogJson.encode(
                publication, Build.VERSION.RELEASE, BuildConfig.VERSION_NAME + "+"
                        + BuildConfig.SOURCE_REVISION.replaceAll("[^A-Za-z0-9.-]", "-"));
    }

    boolean select(CapabilityCatalogSnapshot catalog, String capabilityId, boolean selected,
            Consumer<CapabilityCatalogSnapshot> beforeCommit) {
        boolean accepted = selection.update(catalog, capabilityId, selected,
                publication -> beforeCommit.accept(automatic(catalog, publication)));
        if (accepted) {
            preferences.edit().putStringSet("shared-capabilities", new HashSet<>(selectedIds()))
                    .apply();
        }
        return accepted;
    }
}
