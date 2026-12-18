use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placement {
    Top,
    AboveNitro,
    BelowNitro,
    AboveActivity,
    BelowActivity,
}

impl Placement {
    const ALL: [Self; 5] = [
        Self::Top,
        Self::AboveNitro,
        Self::BelowNitro,
        Self::AboveActivity,
        Self::BelowActivity,
    ];

    fn from_setting(value: &str) -> Self {
        match value {
            "top" => Self::Top,
            "belowNitro" => Self::BelowNitro,
            "aboveActivity" => Self::AboveActivity,
            "belowActivity" | "bottom" => Self::BelowActivity,
            _ => Self::AboveNitro,
        }
    }

    fn from_index(index: u8) -> Self {
        Self::ALL
            .get(usize::from(index))
            .copied()
            .unwrap_or(Self::AboveNitro)
    }

    fn index(self) -> u8 {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(1) as u8
    }
}

const BILLING: &str = "Billing";
const EXPERIENCE: &str = "Experience";
const GAMES_AND_APPS: &str = "Games & Apps";

static PLACEMENT: AtomicU8 = AtomicU8::new(1);

pub(crate) fn set_location(value: &str) {
    PLACEMENT.store(Placement::from_setting(value).index(), Ordering::Release);
}

fn current() -> Placement {
    Placement::from_index(PLACEMENT.load(Ordering::Acquire))
}

/// Progress of one sidebar pass through Discord's section headings.
#[derive(Default)]
pub(super) struct Pass {
    seen_heading: bool,
    after_anchor: bool,
}

impl Pass {
    /// Feeds the next heading label and returns `true` when the Phencord section belongs
    /// directly before it.
    pub(super) fn is_insertion_point(&mut self, label: &str) -> bool {
        let first = !self.seen_heading;
        self.seen_heading = true;
        let after_anchor = std::mem::take(&mut self.after_anchor);
        match current() {
            Placement::Top => first,
            Placement::AboveNitro => label == BILLING,
            Placement::BelowNitro => label == EXPERIENCE,
            Placement::AboveActivity => label == GAMES_AND_APPS,
            Placement::BelowActivity => {
                self.after_anchor = label == GAMES_AND_APPS;
                after_anchor
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk(location: &str, labels: &[&str]) -> Option<usize> {
        set_location(location);
        let mut pass = Pass::default();
        labels.iter().position(|l| pass.is_insertion_point(l))
    }

    const LABELS: [&str; 5] = ["General", BILLING, EXPERIENCE, GAMES_AND_APPS, "Other"];

    #[test]
    fn each_location_picks_its_heading() {
        assert_eq!(walk("top", &LABELS), Some(0));
        assert_eq!(walk("aboveNitro", &LABELS), Some(1));
        assert_eq!(walk("belowNitro", &LABELS), Some(2));
        assert_eq!(walk("aboveActivity", &LABELS), Some(3));
        assert_eq!(walk("belowActivity", &LABELS), Some(4));
        assert_eq!(walk("bottom", &LABELS), Some(4));
        assert_eq!(walk("unknown", &LABELS), Some(1));
        set_location("aboveNitro");
    }
}
