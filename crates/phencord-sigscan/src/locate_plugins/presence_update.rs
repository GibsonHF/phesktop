use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryFormat, BinaryImage, CodeRef};

const SERIALIZER_SIZE: std::ops::RangeInclusive<u64> = 0x100..=0x600;
const NAME_LEN: u64 = 14;
const FIELD_COUNT: u64 = 4;

pub(crate) struct PresenceUpdateAnchors {
    pooled: HashSet<u64>,
    status: HashSet<u64>,
    since: HashSet<u64>,
    activities: HashSet<u64>,
    afk: HashSet<u64>,
}

impl PresenceUpdateAnchors {
    pub(crate) fn collect(img: &BinaryImage<'_>) -> Self {
        let find = |needle: &[u8]| -> HashSet<u64> {
            img.find_bytes_in_rodata(needle).into_iter().collect()
        };
        let mut pooled = find(b"PresenceUpdatestatussinceactivitiesafk");
        if pooled.is_empty() {
            pooled = find(b"statussinceactivitiesafk");
        }
        let split = pooled.is_empty();
        let field = |name: &[u8]| if split { find(name) } else { HashSet::new() };
        Self {
            status: field(b"status"),
            since: field(b"since"),
            activities: field(b"activities"),
            afk: field(b"afk"),
            pooled,
        }
    }

    pub(crate) fn extend_targets(&self, targets: &mut HashSet<u64>) {
        for set in [&self.pooled, &self.status, &self.since, &self.activities, &self.afk] {
            targets.extend(set);
        }
    }

    pub(crate) fn locate(&self, img: &BinaryImage<'_>, refs: &[CodeRef]) -> Option<u64> {
        let mut pooled_funcs = BTreeSet::new();
        let mut field_hits: BTreeMap<(u64, u64), u8> = BTreeMap::new();
        for r in refs {
            let bit = u8::from(self.status.contains(&r.target_va))
                | u8::from(self.since.contains(&r.target_va)) << 1
                | u8::from(self.activities.contains(&r.target_va)) << 2
                | u8::from(self.afk.contains(&r.target_va)) << 3;
            let pooled = self.pooled.contains(&r.target_va);
            if bit == 0 && !pooled {
                continue;
            }
            let Some(range) = img.find_function(r.insn_va) else {
                continue;
            };
            let func = (range.start, range.end);
            if pooled {
                pooled_funcs.insert(func);
            }
            *field_hits.entry(func).or_insert(0) |= bit;
        }
        let in_range = |&(start, end): &(u64, u64)| {
            SERIALIZER_SIZE.contains(&end.saturating_sub(start)) && opens_value_struct(img, start, end)
        };
        if let Some(&(start, _)) = pooled_funcs.iter().find(|f| in_range(f)) {
            return Some(img.va_to_rva(start));
        }
        let mut matches = field_hits
            .into_iter()
            .filter(|&(func, mask)| mask == 0b1111 && in_range(&func));
        let (func, _) = matches.next()?;
        matches.next().is_none().then(|| img.va_to_rva(func.0))
    }
}

pub(super) fn opens_value_struct(img: &BinaryImage<'_>, start: u64, end: u64) -> bool {
    if img.arch != Arch::X64 || img.format != BinaryFormat::Elf {
        return true;
    }
    let steps = func_decode::decode_func(img, start, end);
    let loads = |reg: u8, value: u64| {
        steps
            .iter()
            .take(16)
            .any(|s| matches!(s.op, StepOp::MovImm { reg: r, value: v } if r == reg && v == value))
    };
    loads(2, NAME_LEN) && loads(1, FIELD_COUNT)
}
