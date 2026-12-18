use crate::image::{Arch, BinaryFormat, BinaryImage};

const SYS_EPOLL_PWAIT: u32 = 281;
const SYS_EPOLL_PWAIT2: u32 = 441;
const MOV_EAX_IMM32_LEN: usize = 5;
const SYSCALL_WINDOW: usize = 24;

/// Locates the raw `epoll_pwait` / `epoll_pwait2` syscall sites of the GPUI event loop on Linux
/// x86-64 (the `polling` crate issues these directly, bypassing libc). Each RVA points at the
/// `mov eax, <nr>` that precedes the `syscall`, and both sites must sit in the same function.
pub(super) fn locate_epoll_wait_sites(img: &BinaryImage<'_>) -> Vec<u64> {
    if img.format != BinaryFormat::Elf || img.arch != Arch::X64 {
        return Vec::new();
    }
    let pwait = syscall_sites(img, SYS_EPOLL_PWAIT);
    let pwait2 = syscall_sites(img, SYS_EPOLL_PWAIT2);
    let ([pwait], [pwait2]) = (pwait.as_slice(), pwait2.as_slice()) else {
        return Vec::new();
    };
    let same_function = match (img.find_function(*pwait), img.find_function(*pwait2)) {
        (Some(a), Some(b)) => a.start == b.start,
        _ => false,
    };
    if !same_function {
        return Vec::new();
    }
    vec![img.va_to_rva(*pwait2), img.va_to_rva(*pwait)]
}

fn syscall_sites(img: &BinaryImage<'_>, number: u32) -> Vec<u64> {
    movs_before_syscall(img.text.bytes, number)
        .into_iter()
        .map(|at| img.text.va + at as u64)
        .collect()
}

fn movs_before_syscall(text: &[u8], number: u32) -> Vec<usize> {
    let mut needle = [0xb8, 0, 0, 0, 0];
    needle[1..].copy_from_slice(&number.to_le_bytes());
    memchr::memmem::find_iter(text, &needle)
        .filter(|&at| {
            let after = at + MOV_EAX_IMM32_LEN;
            text.get(after..after + SYSCALL_WINDOW)
                .is_some_and(|window| memchr::memmem::find(window, &[0x0f, 0x05]).is_some())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_with(sites: &[(u32, usize)]) -> Vec<u8> {
        let mut text = vec![0x90u8; 0x200];
        for &(number, at) in sites {
            text[at] = 0xb8;
            text[at + 1..at + 5].copy_from_slice(&number.to_le_bytes());
            text[at + 5..at + 7].copy_from_slice(&[0x48, 0x89]);
            text[at + 12..at + 14].copy_from_slice(&[0x0f, 0x05]);
        }
        text
    }

    #[test]
    fn finds_only_movs_followed_by_a_syscall() {
        let mut text = text_with(&[(SYS_EPOLL_PWAIT, 0x40), (SYS_EPOLL_PWAIT2, 0x100)]);
        text[0x180] = 0xb8;
        text[0x181..0x185].copy_from_slice(&SYS_EPOLL_PWAIT.to_le_bytes());
        assert_eq!(movs_before_syscall(&text, SYS_EPOLL_PWAIT), vec![0x40]);
        assert_eq!(movs_before_syscall(&text, SYS_EPOLL_PWAIT2), vec![0x100]);
    }
}
