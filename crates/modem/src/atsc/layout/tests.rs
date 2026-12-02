use super::*;

/// Every filled cell of A/53 Part 2 Table 5.2, read from the standard's text: segment, symbol,
/// trellis coder, byte and the higher bit of the pair.
const TABLE_5_2: [(usize, usize, usize, usize, u8); 136] = [
    (0, 0, 0, 0, 7),
    (1, 0, 4, 208, 5),
    (2, 0, 8, 412, 3),
    (3, 0, 0, 616, 1),
    (4, 0, 4, 828, 7),
    (0, 1, 1, 1, 7),
    (1, 1, 5, 209, 5),
    (2, 1, 9, 413, 3),
    (3, 1, 1, 617, 1),
    (4, 1, 5, 829, 7),
    (0, 2, 2, 2, 7),
    (1, 2, 6, 210, 5),
    (2, 2, 10, 414, 3),
    (3, 2, 2, 618, 1),
    (4, 2, 6, 830, 7),
    (0, 3, 3, 3, 7),
    (1, 3, 7, 211, 5),
    (2, 3, 11, 415, 3),
    (3, 3, 3, 619, 1),
    (0, 4, 4, 4, 7),
    (1, 4, 8, 212, 5),
    (2, 4, 0, 416, 3),
    (3, 4, 4, 620, 1),
    (0, 5, 5, 5, 7),
    (1, 5, 9, 213, 5),
    (2, 5, 1, 417, 3),
    (3, 5, 5, 621, 1),
    (0, 6, 6, 6, 7),
    (1, 6, 10, 214, 5),
    (2, 6, 2, 418, 3),
    (3, 6, 6, 622, 1),
    (0, 7, 7, 7, 7),
    (1, 7, 11, 215, 5),
    (2, 7, 3, 419, 3),
    (3, 7, 7, 623, 1),
    (0, 8, 8, 8, 7),
    (1, 8, 0, 204, 5),
    (2, 8, 4, 408, 3),
    (3, 8, 8, 612, 1),
    (0, 9, 9, 9, 7),
    (1, 9, 1, 205, 5),
    (2, 9, 5, 409, 3),
    (3, 9, 9, 613, 1),
    (0, 10, 10, 10, 7),
    (1, 10, 2, 206, 5),
    (2, 10, 6, 410, 3),
    (3, 10, 10, 614, 1),
    (0, 11, 11, 11, 7),
    (1, 11, 3, 207, 5),
    (2, 11, 7, 411, 3),
    (3, 11, 11, 615, 1),
    (0, 12, 0, 0, 5),
    (1, 12, 4, 208, 3),
    (2, 12, 8, 412, 1),
    (3, 12, 0, 624, 7),
    (0, 13, 1, 1, 5),
    (1, 13, 5, 209, 3),
    (2, 13, 9, 413, 1),
    (3, 13, 1, 625, 7),
    (0, 19, 7, 7, 5),
    (1, 19, 11, 215, 3),
    (2, 19, 3, 419, 1),
    (3, 19, 7, 631, 7),
    (0, 20, 8, 8, 5),
    (1, 20, 0, 204, 3),
    (2, 20, 4, 408, 1),
    (3, 20, 8, 632, 7),
    (0, 21, 9, 9, 5),
    (1, 21, 1, 205, 3),
    (2, 21, 5, 409, 1),
    (3, 21, 9, 633, 7),
    (0, 22, 10, 10, 5),
    (1, 22, 2, 206, 3),
    (2, 22, 6, 410, 1),
    (3, 22, 10, 634, 7),
    (0, 23, 11, 11, 5),
    (1, 23, 3, 207, 3),
    (2, 23, 7, 411, 1),
    (3, 23, 11, 635, 7),
    (0, 24, 0, 0, 3),
    (1, 24, 4, 208, 1),
    (2, 24, 8, 420, 7),
    (3, 24, 0, 624, 5),
    (0, 25, 1, 1, 3),
    (1, 25, 5, 209, 1),
    (2, 25, 9, 421, 7),
    (3, 25, 1, 625, 5),
    (0, 31, 7, 7, 3),
    (1, 31, 11, 215, 1),
    (2, 31, 3, 427, 7),
    (0, 32, 8, 8, 3),
    (1, 32, 0, 204, 1),
    (2, 32, 4, 428, 7),
    (0, 33, 9, 9, 3),
    (1, 33, 1, 205, 1),
    (2, 33, 5, 429, 7),
    (0, 34, 10, 10, 3),
    (1, 34, 2, 206, 1),
    (2, 34, 6, 430, 7),
    (0, 35, 11, 11, 3),
    (1, 35, 3, 207, 1),
    (2, 35, 7, 431, 7),
    (0, 36, 0, 0, 1),
    (1, 36, 4, 216, 7),
    (2, 36, 8, 420, 5),
    (0, 37, 1, 1, 1),
    (1, 37, 5, 217, 7),
    (2, 37, 9, 421, 5),
    (0, 47, 11, 11, 1),
    (1, 47, 3, 227, 7),
    (0, 48, 0, 12, 7),
    (1, 48, 4, 216, 5),
    (0, 49, 1, 13, 7),
    (1, 49, 5, 217, 5),
    (0, 95, 11, 23, 1),
    (0, 96, 0, 24, 7),
    (0, 97, 1, 25, 7),
    (0, 767, 11, 191, 1),
    (0, 768, 0, 192, 7),
    (0, 769, 1, 193, 7),
    (0, 815, 11, 203, 1),
    (1, 815, 3, 419, 7),
    (2, 815, 7, 623, 5),
    (3, 815, 11, 827, 3),
    (0, 816, 0, 204, 7),
    (1, 816, 4, 408, 5),
    (2, 816, 8, 612, 3),
    (3, 816, 0, 816, 1),
    (0, 817, 1, 205, 7),
    (1, 817, 5, 409, 5),
    (2, 817, 9, 613, 3),
    (3, 817, 1, 817, 1),
    (0, 827, 11, 215, 7),
    (1, 827, 3, 419, 5),
    (2, 827, 7, 623, 3),
    (3, 827, 11, 827, 1),
];

#[test]
fn the_layout_matches_table_5_2() {
    for (segment, symbol, trellis, byte, high) in TABLE_5_2 {
        let position = segment * DATA_SYMBOLS + symbol;
        let entry = usize::from(LAYOUT[position]);
        assert_eq!(
            coder(segment, symbol),
            trellis,
            "coder at {segment}/{symbol}"
        );
        assert_eq!(entry / 4, byte, "byte at {segment}/{symbol}");
        assert_eq!(
            7 - 2 * (entry % 4) as u8,
            high,
            "bits at {segment}/{symbol}"
        );
    }
}

#[test]
fn every_byte_is_sent_whole_by_one_coder() {
    let mut seen = vec![[usize::MAX; 4]; BLOCK_BYTES];
    for (position, &entry) in LAYOUT.iter().enumerate() {
        let (byte, pair) = (usize::from(entry) / 4, usize::from(entry) % 4);
        assert_eq!(
            seen[byte][pair],
            usize::MAX,
            "byte {byte} pair {pair} twice"
        );
        seen[byte][pair] = position;
    }
    for (byte, positions) in seen.iter().enumerate() {
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "byte {byte} out of order"
        );
        let coders = positions.map(|p| coder(p / DATA_SYMBOLS, p % DATA_SYMBOLS));
        assert!(
            coders.iter().all(|&c| c == coders[0]),
            "byte {byte} split over coders"
        );
    }
}

#[test]
fn finished_bytes_never_reach_later_segments() {
    for segments in 0..=BLOCK_SEGMENTS {
        let done = bytes_done(segments);
        let last = LAYOUT[segments * DATA_SYMBOLS..]
            .iter()
            .map(|&entry| usize::from(entry) / 4)
            .min()
            .unwrap_or(BLOCK_BYTES);
        assert!(done <= last, "{segments} segments");
    }
    assert_eq!(bytes_done(BLOCK_SEGMENTS), BLOCK_BYTES);
}
