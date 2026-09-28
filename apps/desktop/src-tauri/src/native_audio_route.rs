use capyio_core::ProfileId;

/// Do not let the generic control-only path report a usable audio Route before
/// the product owns its negotiated worker and media-readiness evidence.
pub(crate) fn require_product_data_path(profile: &ProfileId) -> Result<(), String> {
    if *profile == ProfileId::audio_frames_v1() {
        return Err("统一音频 Route 的自动启动尚未接通，未申请占用或启动硬件。当前可使用音频专项测试入口；控制连接成功不代表音频可用。".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_cannot_fall_through_to_control_only_success() {
        assert!(require_product_data_path(&ProfileId::audio_frames_v1()).is_err());
        assert!(require_product_data_path(&ProfileId::touchpad_frames_v1()).is_ok());
    }
}
