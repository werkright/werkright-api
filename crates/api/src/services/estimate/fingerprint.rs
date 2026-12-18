//! A fingerprint of a job's description for finding the same ad under another company name (an agency repost, a
//! brand): 64 MinHash values over word 5-grams and 16 LSH band hashes of 4 values each. Two jobs whose texts share
//! 80 percent of their 5-grams share a band with a probability above 99.9 percent. Hashes are FNV-1a and fixed
//! permutations, so fingerprints stay comparable across builds.

use regex::Regex;
use std::sync::LazyLock;

const PERMUTATIONS: usize = 64;
const BAND_ROWS: usize = 4;
const SHINGLE: usize = 5;
const MIN_CHARS: usize = 400;
const MIN_SHINGLES: usize = 20;
/// The Mersenne prime 2^61 - 1 of the permutations.
const PRIME: u64 = (1 << 61) - 1;

static LINKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https?://\S+|www\.\S+").unwrap());

static SEEDS: LazyLock<Vec<(u64, u64)>> = LazyLock::new(|| {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    (0..PERMUTATIONS).map(|_| (next() % (PRIME - 1) + 1, next() % PRIME)).collect()
});

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// The band hashes and the signature (64 values of 4 bytes) of a description, none when the text is too short to
/// say anything.
pub fn fingerprint(text: &str) -> Option<(Vec<i64>, Vec<u8>)> {
    if text.chars().count() < MIN_CHARS {
        return None;
    }
    let lower = LINKS.replace_all(&text.to_lowercase(), " ").to_string();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).collect();
    if words.len() < SHINGLE + MIN_SHINGLES {
        return None;
    }
    let mut mins = vec![u64::MAX; PERMUTATIONS];
    for window in words.windows(SHINGLE) {
        let h = fnv(window.join(" ").as_bytes()) % PRIME;
        for (min, (a, b)) in mins.iter_mut().zip(SEEDS.iter()) {
            let value = ((u128::from(*a) * u128::from(h) + u128::from(*b)) % u128::from(PRIME)) as u64;
            if value < *min {
                *min = value;
            }
        }
    }
    let values: Vec<u32> = mins.iter().map(|m| *m as u32).collect();
    let bands = values
        .chunks(BAND_ROWS)
        .enumerate()
        .map(|(i, rows)| {
            let mut bytes = (i as u32).to_le_bytes().to_vec();
            rows.iter().for_each(|r| bytes.extend(r.to_le_bytes()));
            fnv(&bytes) as i64
        })
        .collect();
    Some((bands, values.iter().flat_map(|v| v.to_le_bytes()).collect()))
}

/// Estimated Jaccard similarity of two signatures: the share of equal MinHash values.
pub fn similarity(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let same = a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).filter(|(x, y)| x == y).count();
    same as f32 / (a.len() / 4) as f32
}
