use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KeyboardSwitchHotkey {
    Off,
    #[default]
    CtrlAltK,
    CtrlAltSpace,
    ScrollLock,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct EdgePreferences {
    pub clipboard_sync_enabled: bool,
    pub corner_px: u16,
    pub dwell_ms: u16,
    pub lock_with_l: bool,
    pub win_l_locks_host: bool,
    pub keyboard_follows_pointer: bool,
    pub mouse_lr_chord_switch: bool,
    pub touchpad_five_finger_tap_switch: bool,
    pub keyboard_switch_hotkey: KeyboardSwitchHotkey,
    pub alpha_hold_switch_ms: u16,
}

impl Default for EdgePreferences {
    fn default() -> Self {
        Self {
            clipboard_sync_enabled: false,
            corner_px: 24,
            dwell_ms: 0,
            lock_with_l: false,
            win_l_locks_host: false,
            keyboard_follows_pointer: true,
            mouse_lr_chord_switch: true,
            touchpad_five_finger_tap_switch: true,
            keyboard_switch_hotkey: KeyboardSwitchHotkey::CtrlAltK,
            alpha_hold_switch_ms: 0,
        }
    }
}

impl EdgePreferences {
    pub fn validate(self) -> Result<(), String> {
        if self.corner_px > 256
            || self.dwell_ms > 2000
            || (self.alpha_hold_switch_ms != 0
                && !(400..=3000).contains(&self.alpha_hold_switch_ms))
        {
            return Err("input preference out of range".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_preferences_default_manual_switches_without_breaking_deserialize() {
        let parsed: EdgePreferences = serde_json::from_str(
            r#"{"clipboard_sync_enabled":true,"corner_px":16,"dwell_ms":100,"lock_with_l":true}"#,
        )
        .expect("deserialize legacy preferences");
        assert!(parsed.clipboard_sync_enabled);
        assert_eq!(parsed.corner_px, 16);
        assert!(parsed.keyboard_follows_pointer);
        assert!(parsed.mouse_lr_chord_switch);
        assert!(parsed.touchpad_five_finger_tap_switch);
        assert_eq!(
            parsed.keyboard_switch_hotkey,
            KeyboardSwitchHotkey::CtrlAltK
        );
        assert_eq!(parsed.alpha_hold_switch_ms, 0);
        assert!(parsed.validate().is_ok());

        let invalid_short = EdgePreferences {
            alpha_hold_switch_ms: 150,
            ..Default::default()
        };
        assert!(invalid_short.validate().is_err());

        let valid_hold = EdgePreferences {
            alpha_hold_switch_ms: 900,
            ..Default::default()
        };
        assert!(valid_hold.validate().is_ok());
    }
}
