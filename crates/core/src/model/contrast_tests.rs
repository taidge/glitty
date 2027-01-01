use super::*;

const BLACK: Rgb = [0; 3];
const WHITE: Rgb = [255; 3];

#[test]
fn preserves_exact_box_block_and_powerline_ranges() {
    for ch in [
        '\u{2500}', '─', '╋', '█', '\u{259f}', '\u{e0a4}', '\u{e0b0}', '\u{e0d6}',
    ] {
        assert!(skip(ch), "{ch:?}");
    }
    for ch in [
        ' ', 'A', '界', '\u{24ff}', '\u{25a0}', '\u{e0a0}', '\u{e0a3}', '\u{e0d7}', '\u{f303}',
    ] {
        assert!(!skip(ch), "{ch:?}");
    }
}

#[test]
fn sufficient_contrast_and_disabled_adjustment_preserve_input() {
    let mut cache = Cache::new(4.5);
    assert_eq!(cache.adjust([30; 3], [204; 3]), [204; 3]);
    assert_eq!(cache.adjust(WHITE, BLACK), BLACK);
    assert_eq!(cache.adjust(BLACK, WHITE), WHITE);
    // The threshold itself is inclusive.
    let ratio = contrast(luminance([78; 3]), luminance([100; 3]));
    assert_eq!(Cache::new(ratio).adjust([78; 3], [100; 3]), [100; 3]);
    for ratio in [-4., 0., 1.] {
        let mut cache = Cache::new(ratio);
        assert_eq!(cache.adjust(BLACK, BLACK), BLACK);
        assert!(cache.entries.iter().all(Option::is_none));
    }
}

#[test]
fn reference_rgb_vectors_step_toward_black_or_white() {
    let mut cache = Cache::new(4.5);
    // RSCode #2472c8 over #1e1e1e, then #e5e510 over white.
    assert_eq!(cache.adjust([30; 3], [36, 114, 200]), [78, 142, 211]);
    assert_eq!(cache.adjust(WHITE, [229, 229, 16]), [120, 120, 7]);
    assert_eq!(cache.adjust(BLACK, BLACK), [121; 3]);
    assert_eq!(cache.adjust(WHITE, WHITE), [108; 3]);
    // A darker foreground initially moves toward black. White is the
    // only feasible direction here and must start at 10, not zero.
    assert_eq!(cache.adjust([20; 3], [10; 3]), [126; 3]);
}

#[test]
fn extreme_ratios_use_the_better_endpoint_and_invalid_ratios_fall_back() {
    for ratio in [21., 35., f64::MAX] {
        let mut cache = Cache::new(ratio);
        assert_eq!(cache.ratio, 21.);
        assert_eq!(cache.adjust(BLACK, BLACK), WHITE);
        assert_eq!(cache.adjust(WHITE, WHITE), BLACK);
        assert_eq!(cache.adjust([100; 3], [99; 3]), WHITE);
        assert_eq!(cache.adjust([128; 3], [130; 3]), BLACK);
    }
    for ratio in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            Cache::new(ratio).adjust([30; 3], [36, 114, 200]),
            [78, 142, 211]
        );
    }
}

#[test]
fn cache_hits_and_collisions_keep_both_colors_in_the_key() {
    let mut cache = Cache::new(4.5);
    for _ in 0..10 {
        assert_eq!(cache.adjust(BLACK, BLACK), [121; 3]);
        assert_eq!(cache.adjust(WHITE, BLACK), BLACK);
    }
    let mut seen = [None; SLOTS];
    for n in 0..=SLOTS {
        let fg = [n as u8, (n >> 8) as u8, 42];
        let slot = index(BLACK, fg);
        assert_eq!(cache.adjust(BLACK, fg), adjusted(BLACK, fg, 4.5));
        if let Some(old) = seen[slot] {
            assert_eq!(cache.entries[slot].unwrap().fg, fg);
            assert_eq!(cache.adjust(BLACK, old), adjusted(BLACK, old, 4.5));
            assert_eq!(cache.entries[slot].unwrap().fg, old);
            assert_eq!(cache.entries.len(), SLOTS);
            return;
        }
        seen[slot] = Some(fg);
    }
    panic!("more colors than cache slots must collide");
}
