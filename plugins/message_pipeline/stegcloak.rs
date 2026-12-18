use aes::Aes256;
use ctr::cipher::{KeyIvInit, StreamCipher};
use pbkdf2::pbkdf2_hmac;
use sha2::Sha512;

type Aes256Ctr = ctr::Ctr128BE<Aes256>;

pub(super) const ZERO_WIDTH: [char; 6] = [
    '\u{200c}', '\u{200d}', '\u{2061}', '\u{2062}', '\u{2063}', '\u{2064}',
];

const SALT_LEN: usize = 8;
const KEY_ROUNDS: u32 = 10_000;

fn derive_iv_and_key(password: &str, salt: &[u8]) -> ([u8; 16], [u8; 32]) {
    let mut derived = [0u8; 48];
    pbkdf2_hmac::<Sha512>(password.as_bytes(), salt, KEY_ROUNDS, &mut derived);
    let mut iv = [0u8; 16];
    let mut key = [0u8; 32];
    iv.copy_from_slice(&derived[..16]);
    key.copy_from_slice(&derived[16..]);
    (iv, key)
}

fn apply_keystream(password: &str, salt: &[u8], data: &mut [u8]) {
    let (iv, key) = derive_iv_and_key(password, salt);
    Aes256Ctr::new(&key.into(), &iv.into()).apply_keystream(data);
}

fn lzutf8_decompress(input: &[u8]) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::with_capacity(input.len() * 2);
    let mut pos = 0;
    while pos < input.len() {
        let value = input[pos];
        if value >> 6 != 3 {
            out.push(value);
            pos += 1;
            continue;
        }
        let length_id = value >> 5;
        if pos + 1 >= input.len() || (pos + 2 >= input.len() && length_id == 7) {
            break;
        }
        if input[pos + 1] >> 7 == 1 {
            out.push(value);
            pos += 1;
            continue;
        }
        let match_length = usize::from(value & 31);
        let distance = if length_id == 6 {
            let distance = usize::from(input[pos + 1]);
            pos += 2;
            distance
        } else {
            let distance = usize::from(input[pos + 1]) << 8 | usize::from(input[pos + 2]);
            pos += 3;
            distance
        };
        let start = out.len().checked_sub(distance)?;
        for offset in 0..match_length {
            out.push(*out.get(start + offset)?);
        }
    }
    Some(out)
}

fn pair_score(stream: &[char], symbol: char) -> usize {
    let mut score = 0;
    let mut run = 0;
    for &c in stream.iter().chain(std::iter::once(&'\0')) {
        if c == symbol {
            run += 1;
        } else {
            score += run / 2;
            run = 0;
        }
    }
    score
}

fn compress_stream(stream: &[char]) -> String {
    let mut ranked: Vec<usize> = (0..4).collect();
    ranked.sort_by_key(|&i| std::cmp::Reverse(pair_score(stream, ZERO_WIDTH[i])));
    let mut chosen = [ranked[0], ranked[1]];
    chosen.sort_unstable();
    let [first, second] = chosen;
    let flag_index = match (first, second) {
        (0, 1) => 0,
        (0, 2) => 1,
        (0, 3) => 2,
        (1, 2) => 3,
        (1, 3) => 4,
        _ => 5,
    };
    let body: String = stream.iter().collect();
    let first_pair = [ZERO_WIDTH[first]; 2].iter().collect::<String>();
    let second_pair = [ZERO_WIDTH[second]; 2].iter().collect::<String>();
    let body = body
        .replace(&second_pair, &ZERO_WIDTH[5].to_string())
        .replace(&first_pair, &ZERO_WIDTH[4].to_string());
    format!("{}{body}", ZERO_WIDTH[flag_index])
}

fn expand_stream(stream: &[char]) -> Option<Vec<char>> {
    let (&flag, body) = stream.split_first()?;
    let (first, second) = match ZERO_WIDTH.iter().position(|&c| c == flag)? {
        0 => (0, 1),
        1 => (0, 2),
        2 => (0, 3),
        3 => (1, 2),
        4 => (1, 3),
        _ => (2, 3),
    };
    let body: String = body.iter().collect();
    let first_pair = [ZERO_WIDTH[first]; 2].iter().collect::<String>();
    let second_pair = [ZERO_WIDTH[second]; 2].iter().collect::<String>();
    let expanded = body
        .replace(ZERO_WIDTH[5], &second_pair)
        .replace(ZERO_WIDTH[4], &first_pair);
    Some(expanded.chars().collect())
}

fn detach_stream(text: &str) -> Option<Vec<char>> {
    let mut detached: Vec<char> = Vec::new();
    for word in text.split(' ') {
        let chars: Vec<char> = word.chars().collect();
        if !chars.iter().any(|c| ZERO_WIDTH.contains(c)) {
            continue;
        }
        let limit = chars
            .iter()
            .position(|c| !ZERO_WIDTH.contains(c))
            .unwrap_or(chars.len().saturating_sub(1));
        detached = chars[..limit].to_vec();
    }
    (!detached.is_empty()).then_some(detached)
}

pub(super) fn hide(
    message: &str,
    password: &str,
    cover: &str,
    salt: [u8; SALT_LEN],
    embed_roll: usize,
) -> Option<String> {
    let words: Vec<&str> = cover.split(' ').collect();
    if words.len() < 2 {
        return None;
    }
    let mut payload: Vec<u8> = message.bytes().map(|b| !b).collect();
    apply_keystream(password, &salt, &mut payload);
    let mut stream: Vec<char> = vec![ZERO_WIDTH[1]];
    for byte in salt.iter().chain(payload.iter()) {
        for shift in [6, 4, 2, 0] {
            stream.push(ZERO_WIDTH[usize::from((byte >> shift) & 3)]);
        }
    }
    let hidden = compress_stream(&stream);
    let target = embed_roll % (words.len() / 2);
    let mut out: Vec<String> = words[..=target].iter().map(|w| (*w).to_owned()).collect();
    out.push(format!("{hidden}{}", words[target + 1]));
    out.extend(words[target + 2..].iter().map(|w| (*w).to_owned()));
    Some(out.join(" "))
}

pub(super) fn reveal(text: &str, password: &str) -> Option<String> {
    let stream = expand_stream(&detach_stream(text)?)?;
    let (&flag, symbols) = stream.split_first()?;
    if flag != ZERO_WIDTH[1] || symbols.len() % 4 != 0 {
        return None;
    }
    let mut bytes: Vec<u8> = Vec::with_capacity(symbols.len() / 4);
    for group in symbols.chunks(4) {
        let mut byte = 0u8;
        for c in group {
            let bits = ZERO_WIDTH[..4].iter().position(|z| z == c)?;
            byte = byte << 2 | bits as u8;
        }
        bytes.push(byte);
    }
    if bytes.len() <= SALT_LEN {
        return None;
    }
    let (salt, payload) = bytes.split_at(SALT_LEN);
    let mut payload = payload.to_vec();
    apply_keystream(password, salt, &mut payload);
    let compressed: Vec<u8> = payload.iter().map(|b| !b).collect();
    String::from_utf8(lzutf8_decompress(&compressed)?).ok()
}
