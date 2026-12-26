use std::collections::{BTreeMap, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::plugins::api::PluginContext;

use super::helpers::{random_filename_chars, read_setting_string_tolerant, split_filename_parts};

const MAX_TRACKED_UPLOADS: usize = 256;

#[derive(Clone, Debug)]
pub(super) struct AnonSettingsSnapshot {
    pub(super) enabled_by_default: bool,
    pub(super) method: String,
    pub(super) rand_len: usize,
    pub(super) consistent: String,
}

impl Default for AnonSettingsSnapshot {
    fn default() -> Self {
        Self {
            enabled_by_default: true,
            method: "0".to_owned(),
            rand_len: 7,
            consistent: "image".to_owned(),
        }
    }
}

impl AnonSettingsSnapshot {
    pub(super) fn from_ctx(ctx: &PluginContext<'_>) -> Self {
        let cleaned: String = ctx
            .str("consistent")
            .chars()
            .filter(|&c| {
                !c.is_control()
                    && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            })
            .collect();
        let cleaned = cleaned.replace("..", "");
        let cleaned = cleaned
            .trim_matches(|c: char| c.is_whitespace() || c == '.')
            .to_owned();
        let consistent = if cleaned.is_empty() {
            "image".to_owned()
        } else {
            cleaned
        };
        Self {
            enabled_by_default: ctx.bool("anonymiseByDefault"),
            method: read_setting_string_tolerant(ctx, "method")
                .trim()
                .to_owned(),
            rand_len: ctx.usize("randomisedLength").clamp(1, 64),
            consistent,
        }
    }

    pub(super) fn anonymise_one(&self, orig_name: &str, ts_offset: u128) -> Option<String> {
        if orig_name.is_empty() {
            return None;
        }
        let (spoiler, orig_stem, ext) = split_filename_parts(orig_name);
        let new_stem = match self.method.as_str() {
            "1" => self.consistent.clone(),
            "2" => {
                let base_ts_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                (base_ts_ms + ts_offset).to_string()
            }
            _ => {
                let mut candidate = random_filename_chars(self.rand_len);
                if candidate == orig_stem {
                    candidate = random_filename_chars(self.rand_len);
                }
                candidate
            }
        };
        let new_name = format!("{spoiler}{new_stem}{ext}");
        (new_name != orig_name).then_some(new_name)
    }
}

struct SlotUpload {
    original: String,
    sent: String,
    posted: bool,
}

#[derive(Default)]
pub(super) struct AnonRuntimeState {
    pub(super) settings: AnonSettingsSnapshot,
    uploads: BTreeMap<u64, SlotUpload>,
    pub(super) upload_choices: BTreeMap<u64, bool>,
    spawned: VecDeque<(u64, String)>,
}

impl AnonRuntimeState {
    pub(super) fn clear(&mut self) {
        self.uploads.clear();
        self.upload_choices.clear();
        self.spawned.clear();
    }

    pub(super) fn remember_spawn(&mut self, upload_id: u64, name: &str) {
        self.spawned.retain(|(id, _)| *id != upload_id);
        self.spawned.push_back((upload_id, name.to_owned()));
        while self.spawned.len() > MAX_TRACKED_UPLOADS {
            self.spawned.pop_front();
        }
    }

    pub(super) fn take_spawn(&mut self, name: &str) -> Option<u64> {
        let at = self.spawned.iter().position(|(_, n)| n == name)?;
        self.spawned.remove(at).map(|(id, _)| id)
    }

    pub(super) fn stores_real_name(&self, upload_id: u64) -> bool {
        self.uploads
            .get(&upload_id)
            .is_some_and(|upload| upload.sent == upload.original)
    }

    pub(super) fn stores_other_name(&self, upload_id: u64) -> bool {
        self.uploads
            .get(&upload_id)
            .is_some_and(|upload| upload.sent != upload.original)
    }

    pub(super) fn anonymises(&self, upload_id: u64) -> bool {
        self.upload_choices
            .get(&upload_id)
            .copied()
            .unwrap_or(self.settings.enabled_by_default)
    }

    pub(super) fn toggle_upload(&mut self, upload_id: u64) {
        let anonymise = !self.anonymises(upload_id);
        self.upload_choices.insert(upload_id, anonymise);
        while self.upload_choices.len() > MAX_TRACKED_UPLOADS {
            self.upload_choices.pop_first();
        }
    }

    pub(super) fn remember_upload(&mut self, upload_id: u64, original: &str, sent: &str) {
        self.uploads.insert(
            upload_id,
            SlotUpload {
                original: original.to_owned(),
                sent: sent.to_owned(),
                posted: false,
            },
        );
        while self.uploads.len() > MAX_TRACKED_UPLOADS {
            self.uploads.pop_first();
        }
    }

    #[cfg(test)]
    pub(super) fn tracked_uploads(&self) -> usize {
        self.uploads.len()
    }

    pub(super) fn claim_upload(
        &self,
        name: &str,
        stored: Option<&str>,
        claimed: &[u64],
    ) -> Option<u64> {
        let in_storage = |upload: &SlotUpload| stored == Some(upload.sent.as_str());
        let generated = |upload: &SlotUpload| upload.sent == name && upload.sent != upload.original;
        self.uploads
            .iter()
            .filter(|(id, upload)| {
                !claimed.contains(id)
                    && (upload.original == name || upload.sent == name)
                    && (!upload.posted || in_storage(upload) || generated(upload))
            })
            .max_by_key(|(id, upload)| (in_storage(upload), !upload.posted, **id))
            .map(|(id, _)| *id)
    }

    pub(super) fn send_name(
        &mut self,
        upload_id: Option<u64>,
        name: &str,
        stored: Option<&str>,
        snap: &AnonSettingsSnapshot,
        ts_offset: u128,
    ) -> SendName {
        let anonymise = upload_id
            .and_then(|id| self.upload_choices.get(&id).copied())
            .unwrap_or(snap.enabled_by_default);
        let Some(upload) = upload_id.and_then(|id| self.uploads.get_mut(&id)) else {
            return SendName {
                name: anonymise
                    .then(|| snap.anonymise_one(name, ts_offset))
                    .flatten(),
                real_name_stored: anonymise && stored == Some(name),
            };
        };
        upload.posted = true;
        if !anonymise {
            return SendName {
                name: Some(upload.original.clone()),
                real_name_stored: false,
            };
        }
        let kept_at_slot = upload.sent == upload.original;
        SendName {
            name: if kept_at_slot {
                snap.anonymise_one(&upload.original, ts_offset)
            } else {
                Some(upload.sent.clone())
            },
            real_name_stored: kept_at_slot || stored == Some(upload.original.as_str()),
        }
    }
}

pub(super) struct SendName {
    pub(super) name: Option<String>,
    pub(super) real_name_stored: bool,
}

pub(super) fn storage_name(uploaded_filename: &str) -> &str {
    uploaded_filename
        .rsplit_once('/')
        .map_or(uploaded_filename, |(_, name)| name)
}
