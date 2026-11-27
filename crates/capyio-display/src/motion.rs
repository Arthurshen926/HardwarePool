use std::time::Duration;

/// The first picture of an epoch and its final refinement are independently decodable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PictureRequest {
    Initial,
    Motion,
    Refine,
}

/// One instance per capture epoch. Time is measured on the capture worker's monotonic clock.
#[derive(Default)]
pub struct DesktopMotion {
    initialized: bool,
    refine_at: Option<Duration>,
}

impl DesktopMotion {
    pub const SETTLE: Duration = Duration::from_millis(100);

    /// Called only after a desktop texture is available. A pointer-only acquisition or timeout
    /// calls `timer` instead and cannot postpone the refinement.
    pub fn desktop(&mut self, now: Duration, dirty: usize, moved: usize) -> Option<PictureRequest> {
        if !self.initialized {
            self.initialized = true;
            return Some(PictureRequest::Initial);
        }
        if dirty != 0 || moved != 0 {
            self.refine_at = Some(now.saturating_add(Self::SETTLE));
            return Some(PictureRequest::Motion);
        }
        self.timer(now)
    }

    pub fn deadline(&self) -> Option<Duration> {
        self.refine_at
    }

    pub fn timer(&mut self, now: Duration) -> Option<PictureRequest> {
        if self.refine_at.is_some_and(|due| now >= due) {
            self.refine_at = None;
            Some(PictureRequest::Refine)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_on_move_or_damage_and_refine_once_after_last_change() {
        let mut motion = DesktopMotion::default();
        let ms = Duration::from_millis;
        assert_eq!(motion.timer(ms(0)), None);
        assert_eq!(motion.desktop(ms(2), 0, 0), Some(PictureRequest::Initial));
        assert_eq!(motion.desktop(ms(3000), 0, 0), None);
        assert_eq!(motion.desktop(ms(3001), 0, 1), Some(PictureRequest::Motion));
        assert_eq!(motion.desktop(ms(3076), 3, 0), Some(PictureRequest::Motion));
        for t in 3077..3176 {
            assert_eq!(motion.timer(ms(t)), None);
        }
        assert_eq!(motion.desktop(ms(3176), 0, 0), Some(PictureRequest::Refine));
        assert_eq!(motion.timer(ms(9842)), None);
        assert_eq!(motion.desktop(ms(9842), 1, 0), Some(PictureRequest::Motion));
        assert_eq!(motion.desktop(ms(9942), 1, 0), Some(PictureRequest::Motion));
        assert_eq!(motion.timer(ms(10042)), Some(PictureRequest::Refine));
    }
}
