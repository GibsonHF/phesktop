use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, Ui, UiColor, UiNode, UiTarget,
};
use crate::plugins::permissions_rpc_dev::parse_iso8601_epoch_secs;

use super::{anchors, directory};

const FRIEND: u8 = 1;
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const TARGETS: &[UiTarget] = &[anchors::PROFILE_FRAME, anchors::PROFILE_INFO];

pub static FRIENDS_SINCE_SPEC: PluginSpec = PluginSpec {
    id: "friendsSince",
    name: "FriendsSince",
    description: "Shows when you became friends with someone in the user profile",
    authors: &["GibsonHF"],
    tags: &["Friends", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::UI.0 | HookCaps::GATEWAY.0),
    settings: &[],
};

fn civil_from_days(days: i64) -> (i64, usize, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month as usize - 1, day)
}

pub fn format_since(since: &str) -> Option<String> {
    let secs = parse_iso8601_epoch_secs(since)?;
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    Some(format!("{} {day}, {year}", MONTHS[month]))
}

pub struct FriendsSincePlugin;

impl NativePlugin for FriendsSincePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &FRIENDS_SINCE_SPEC
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, _ctx: &PluginContext<'_>) {
        if node.target() == anchors::PROFILE_FRAME {
            anchors::note_profile_frame(node);
            return;
        }
        let Some(user_id) = anchors::profile_user() else {
            return;
        };
        directory::ensure_relationships();
        let Some(since) = directory::friendship(user_id)
            .filter(|f| f.kind == FRIEND)
            .and_then(|f| f.since)
            .and_then(|since| format_since(&since))
        else {
            return;
        };
        let _ = node.push(&Ui::column(
            2.0,
            vec![
                Ui::text("Friends Since")
                    .color(UiColor::Strong)
                    .size(12.0)
                    .weight(700.0),
                Ui::text(since).color(UiColor::Normal).size(14.0),
            ],
        ));
    }
}
