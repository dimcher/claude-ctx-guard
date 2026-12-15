//! MD5, only to name per-transcript state and signal files the same way the Python hooks do.

const SHIFTS: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

fn round_constants() -> [u32; 64] {
    let mut table = [0u32; 64];
    for (index, slot) in table.iter_mut().enumerate() {
        *slot = ((index as f64 + 1.0).sin().abs() * 4294967296.0) as u32;
    }
    table
}

fn padded(data: &[u8]) -> Vec<u8> {
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_le_bytes());
    message
}

fn words(block: &[u8]) -> [u32; 16] {
    let mut out = [0u32; 16];
    for (slot, bytes) in out.iter_mut().zip(block.chunks_exact(4)) {
        *slot = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    }
    out
}

fn mix(round: usize, b: u32, c: u32, d: u32) -> (u32, usize) {
    match round / 16 {
        0 => ((b & c) | (!b & d), round),
        1 => ((d & b) | (!d & c), (5 * round + 1) % 16),
        2 => (b ^ c ^ d, (3 * round + 5) % 16),
        _ => (c ^ (b | !d), (7 * round) % 16),
    }
}

fn process_block(state: &mut [u32; 4], block: &[u8], constants: &[u32; 64]) {
    let chunk = words(block);
    let [mut a, mut b, mut c, mut d] = *state;
    for round in 0..64 {
        let (f, index) = mix(round, b, c, d);
        let sum = a
            .wrapping_add(f)
            .wrapping_add(constants[round])
            .wrapping_add(chunk[index]);
        a = d;
        d = c;
        c = b;
        b = b.wrapping_add(sum.rotate_left(SHIFTS[round]));
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
}

pub fn md5_hex(data: &[u8]) -> String {
    let constants = round_constants();
    let mut state = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    for block in padded(data).chunks_exact(64) {
        process_block(&mut state, block, &constants);
    }
    state
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .map(|byte| format!("{:02x}", byte))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::md5_hex;

    #[test]
    fn empty_input_matches_known_vector() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
    }

    #[test]
    fn abc_matches_known_vector() {
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn pangram_matches_known_vector() {
        assert_eq!(
            md5_hex(b"The quick brown fox jumps over the lazy dog"),
            "9e107d9d372bb6826bd81d3542a419d6"
        );
    }

    #[test]
    fn multi_block_input_matches_known_vector() {
        let digits = "1234567890".repeat(8);
        assert_eq!(
            md5_hex(digits.as_bytes()),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    #[test]
    fn exactly_fifty_six_bytes_needs_an_extra_block() {
        let input = "a".repeat(56);
        assert_eq!(
            md5_hex(input.as_bytes()),
            "3b0c8ac703f828b04c6c197006d17218"
        );
    }
}
