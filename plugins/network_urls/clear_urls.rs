//! ClearURLs tracking parameter sanitizer plugin.

use crate::plugins::api::{
    filter_url_query_params, mutate_json_content, rewrite_urls_in_text, HookCaps, NativePlugin,
    PluginContext, PluginSpec,
};

use super::helpers::{host_matches, parse_http_url, rebuild_url};
use super::host_matchers::{is_amazon_host, is_google_host};

// ---------------------------------------------------------------------------
// 3. ClearURLs
// ---------------------------------------------------------------------------

static CLEAR_URLS_SPEC: PluginSpec = PluginSpec {
    id: "clearURLs",
    name: "ClearURLs",
    description: "Automatically removes tracking elements from URLs you send",
    authors: &["GibsonHF"],
    tags: &["Privacy", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::OUTGOING_MESSAGE.0 | HookCaps::EDIT_MESSAGE.0),
    settings: &[],
};

pub(super) struct ClearUrlsPlugin;

impl ClearUrlsPlugin {
    fn is_global_tracking_param(key_lower: &str) -> bool {
        if key_lower.starts_with("utm_")
            || key_lower.starts_with("ga_")
            || key_lower.starts_with("hsa_")
            || key_lower.starts_with("pk_")
            || key_lower.starts_with("mtm_")
            || key_lower.starts_with("matomo_")
            || key_lower.starts_with("itm_")
            || key_lower.starts_with("wt_")
            || key_lower.starts_with("fb_action_")
            || key_lower.starts_with("pf_rd_")
            || key_lower.starts_with("pd_rd_")
            || key_lower.starts_with("mc_")
            || key_lower.starts_with("_hs")
        {
            return true;
        }
        matches!(
            key_lower,
            "fbclid"
                | "fb_ref"
                | "fb_source"
                | "gclid"
                | "gclsrc"
                | "dclid"
                | "gbraid"
                | "wbraid"
                | "yclid"
                | "ysclid"
                | "ymclid"
                | "msclkid"
                | "twclid"
                | "ttclid"
                | "li_fat_id"
                | "sclid"
                | "sccid"
                | "igshid"
                | "igsh"
                | "ref_src"
                | "ref_url"
                | "ref_campaign"
                | "ref_source"
                | "ref_medium"
                | "pp"
                | "spm"
                | "_ga"
                | "_gl"
                | "_gac"
                | "_ke"
                | "_kx"
                | "wickedid"
                | "oly_enc_id"
                | "oly_anon_id"
                | "vero_id"
                | "vero_conv"
                | "mkt_tok"
                | "nr_email_referer"
                | "ncid"
                | "sr_share"
                | "share_id"
                | "share_source"
                | "share_medium"
                | "share_url"
                | "scid"
                | "hsctatracking"
                | "icid"
                | "trk"
                | "trkemail"
                | "trkinfo"
                | "trackingid"
                | "midtoken"
                | "lipi"
                | "licu"
                | "zanpid"
                | "epik"
                | "rb_clickid"
                | "s_kwcid"
                | "ef_id"
                | "irclickid"
                | "irgwc"
                | "guccounter"
                | "guce_referrer"
                | "guce_referrer_sig"
                | "ocid"
                | "cvid"
                | "mibextid"
                | "rdid"
        )
    }

    fn is_host_tracking_param(host_lower: &str, key_lower: &str) -> bool {
        if host_matches(host_lower, "twitter.com")
            || host_matches(host_lower, "x.com")
            || host_matches(host_lower, "fxtwitter.com")
            || host_matches(host_lower, "vxtwitter.com")
            || host_matches(host_lower, "fixupx.com")
            || host_matches(host_lower, "fixvx.com")
        {
            return matches!(key_lower, "s" | "t" | "src" | "cxt" | "cn" | "reflog");
        }

        if host_matches(host_lower, "youtube.com")
            || host_matches(host_lower, "youtu.be")
            || host_matches(host_lower, "youtube-nocookie.com")
        {
            return matches!(
                key_lower,
                "si" | "feature"
                    | "ab_channel"
                    | "kw"
                    | "app"
                    | "cbrd"
                    | "ucbcb"
                    | "embeds_referring_euri"
                    | "source_ve_path"
            );
        }

        if is_amazon_host(host_lower) {
            return matches!(
                key_lower,
                "ref"
                    | "ref_"
                    | "qid"
                    | "sr"
                    | "keywords"
                    | "dib"
                    | "dib_tag"
                    | "dchild"
                    | "crid"
                    | "sprefix"
                    | "tag"
                    | "linkcode"
                    | "linkid"
                    | "camp"
                    | "creative"
                    | "creativeasin"
                    | "ascsubtag"
                    | "content-id"
                    | "rnid"
                    | "_encoding"
                    | "ie"
            );
        }

        if host_matches(host_lower, "spotify.com") {
            return matches!(key_lower, "si" | "nd" | "context" | "dl_branch" | "pi");
        }

        if host_matches(host_lower, "soundcloud.com") {
            return key_lower == "si";
        }

        if host_matches(host_lower, "ozon.ru") {
            return matches!(key_lower, "asb" | "asb2" | "avtc" | "avte" | "avts");
        }

        if host_lower.contains("yandex.") || host_matches(host_lower, "ya.ru") {
            return key_lower == "clid";
        }

        if host_matches(host_lower, "twitch.tv") {
            return key_lower.starts_with("tt_");
        }

        if host_matches(host_lower, "tiktok.com") {
            return matches!(
                key_lower,
                "_t" | "_r"
                    | "is_from_webapp"
                    | "sender_device"
                    | "sender_web_id"
                    | "is_copy_url"
                    | "u_code"
                    | "preview_pb"
                    | "timestamp"
                    | "user_id"
                    | "sec_user_id"
                    | "tt_from"
                    | "checksum"
                    | "web_id"
                    | "share_app_id"
                    | "share_item_id"
                    | "share_link_id"
            );
        }

        if host_matches(host_lower, "reddit.com") || host_matches(host_lower, "redd.it") {
            return matches!(key_lower, "rdt" | "ref" | "correlation_id");
        }

        if host_matches(host_lower, "instagram.com")
            || host_matches(host_lower, "facebook.com")
            || host_matches(host_lower, "fb.com")
            || host_matches(host_lower, "threads.net")
        {
            return matches!(
                key_lower,
                "ref" | "refid" | "fref" | "__cft__" | "__tn__" | "xmt"
            );
        }

        if host_matches(host_lower, "steampowered.com")
            || host_matches(host_lower, "steamcommunity.com")
        {
            return matches!(key_lower, "snr" | "curator_clanid");
        }

        if host_lower.contains("aliexpress.") {
            return matches!(
                key_lower,
                "algo_pvid"
                    | "algo_exp_id"
                    | "pdp_npi"
                    | "pdp_ext_f"
                    | "curpageloguid"
                    | "utparam-url"
                    | "aff_fcid"
                    | "aff_fsk"
                    | "aff_platform"
                    | "aff_trace_key"
                    | "terminal_id"
            );
        }

        if host_lower.contains("ebay.") {
            return matches!(
                key_lower,
                "amdata"
                    | "mkcid"
                    | "mkrid"
                    | "campid"
                    | "toolid"
                    | "customid"
                    | "_trkparms"
                    | "_trksid"
                    | "itmmeta"
                    | "itmprp"
            );
        }

        if is_google_host(host_lower) {
            return matches!(
                key_lower,
                "ved"
                    | "ei"
                    | "oq"
                    | "aqs"
                    | "gs_lcp"
                    | "gs_lcrp"
                    | "sclient"
                    | "sourceid"
                    | "uact"
                    | "sca_esv"
                    | "bih"
                    | "biw"
                    | "rlz"
                    | "iflsig"
                    | "sxsrf"
                    | "gs_lp"
                    | "sca_upv"
            );
        }

        if host_matches(host_lower, "bilibili.com") || host_matches(host_lower, "b23.tv") {
            return matches!(
                key_lower,
                "spm_id_from"
                    | "from_source"
                    | "vd_source"
                    | "share_plat"
                    | "share_session_id"
                    | "share_tag"
                    | "share_times"
                    | "bbid"
            );
        }

        false
    }

    fn clean_url(url: &str) -> Option<String> {
        let parts = parse_http_url(url)?;
        let host = parts.host_lower.clone();

        // Strip only the Amazon `/ref=...` tracking path segment while preserving subsequent segments.
        let mut working = url.to_owned();
        let mut path_changed = false;
        if is_amazon_host(&host) {
            if let Some(ref_pos) = parts.path.find("/ref=") {
                let after_ref = &parts.path[ref_pos + 1..];
                let rest = match after_ref.find('/') {
                    Some(next_slash) => &after_ref[next_slash..],
                    None => "",
                };
                let clean_path = format!("{}{}", &parts.path[..ref_pos], rest);
                working = rebuild_url(
                    parts.scheme,
                    parts.authority,
                    &clean_path,
                    parts.query,
                    parts.fragment,
                );
                path_changed = true;
            }
        }

        let query_cleaned = filter_url_query_params(&working, |key| {
            let key_lower = key.to_ascii_lowercase();
            Self::is_global_tracking_param(&key_lower)
                || Self::is_host_tracking_param(&host, &key_lower)
        });

        match query_cleaned {
            Some(cleaned) => Some(cleaned),
            None if path_changed => Some(working),
            None => None,
        }
    }
}

impl NativePlugin for ClearUrlsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &CLEAR_URLS_SPEC
    }

    fn on_outgoing_message(&self, msg: &mut serde_json::Value, _ctx: &PluginContext<'_>) -> bool {
        mutate_json_content(msg, |text| rewrite_urls_in_text(text, Self::clean_url))
    }

    fn on_edit_message(&self, content: &mut String, _ctx: &PluginContext<'_>) -> bool {
        if let Some(updated) = rewrite_urls_in_text(content, Self::clean_url) {
            *content = updated;
            true
        } else {
            false
        }
    }
}
