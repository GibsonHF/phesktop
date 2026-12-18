use super::*;

#[test]
fn opaque_fallback_protects_surfaces_when_backdrop_not_drawn() {
    let eng = ThemeEngine {
        active_file: RwLock::new(Some("glass.theme.css".to_owned())),
        parsed: RwLock::new(Some(parse_theme_css(
            ":root { --background-primary: rgba(18, 20, 28, 0.5); }",
            ThemeMode::Dark,
        ))),
        plugin_css: RwLock::new(BTreeMap::new()),
        plugin_css_tokens: RwLock::new(BTreeMap::new()),
        plugin_tokens: RwLock::new(BTreeMap::new()),
        backdrop_drawn: AtomicBool::new(false),
        get_mut_fn: OnceLock::new(),
        get_mut_verified: AtomicBool::new(false),
        semantic_table_bytes: AtomicUsize::new(0),
    };

    let pal_opaque = eng.effective_palette(None);
    assert_eq!(pal_opaque["background-base-low"].a, 255);

    eng.set_backdrop_drawn(true);
    let pal_trans = eng.effective_palette(None);
    assert_eq!(pal_trans["background-base-low"].a, 128);

    // Plugin dynamic CSS & semantic tokens merge live and revert cleanly on disable.
    eng.set_plugin_css("clientTheme", ":root { --brand-experiment: #ff5500; }");
    assert_eq!(eng.plugin_override_count(), 1);
    let pal_with_plugin = eng.effective_palette(None);
    assert_eq!(
        pal_with_plugin.get("background-brand").copied(),
        Some(Color::rgba(0xff, 0x55, 0x00, 255))
    );
    eng.remove_plugin_css("clientTheme");
    assert_eq!(eng.plugin_override_count(), 0);
}

unsafe extern "C" fn mock_get_mut(base: *mut u8, name: *const u8, len: usize) -> *mut u32 {
    let tok = unsafe { std::slice::from_raw_parts(name, len) };
    if tok == b"background-base-low" {
        base.cast::<u32>()
    } else if tok == b"background-brand" {
        // Deliberately out-of-bounds pointer past a 16-byte table.
        unsafe { base.add(64).cast::<u32>() }
    } else {
        std::ptr::null_mut()
    }
}

#[test]
fn apply_to_semantic_table_checks_null_and_bounds() {
    let eng = ThemeEngine {
        active_file: RwLock::new(None),
        parsed: RwLock::new(Some(parse_theme_css(
            ":root { --background-primary: #112233; --brand-500: #abcdef; }",
            ThemeMode::Dark,
        ))),
        plugin_css: RwLock::new(BTreeMap::new()),
        plugin_css_tokens: RwLock::new(BTreeMap::new()),
        plugin_tokens: RwLock::new(BTreeMap::new()),
        backdrop_drawn: AtomicBool::new(false),
        get_mut_fn: OnceLock::new(),
        get_mut_verified: AtomicBool::new(true),
        semantic_table_bytes: AtomicUsize::new(16),
    };
    let _ = eng.get_mut_fn.set(mock_get_mut);

    // Null table pointer must be rejected safely.
    assert_eq!(
        unsafe { eng.apply_to_semantic_table(std::ptr::null_mut(), None) },
        0
    );

    // Only in-bounds slot 0 is written; OOB `background-brand` pointer (+64) is ignored.
    let mut table = [0u32; 4];
    let applied = unsafe { eng.apply_to_semantic_table(table.as_mut_ptr().cast::<u8>(), None) };
    assert_eq!(applied, 1);
    assert_eq!(table[0], Color::rgba(0x11, 0x22, 0x33, 255).to_rgba_u32());

    // Misaligned table pointer must be rejected safely without unaligned read/write UB.
    let mut aligned_buf = [0u32; 8];
    let misaligned_ptr = unsafe { aligned_buf.as_mut_ptr().cast::<u8>().add(1) };
    let applied_misaligned = unsafe { eng.apply_to_semantic_table(misaligned_ptr, None) };
    assert_eq!(applied_misaligned, 0);
    assert_eq!(aligned_buf, [0u32; 8]);

    // Zero `semantic_table_bytes` must fail closed instead of bypassing upper-bound checks.
    eng.semantic_table_bytes.store(0, Ordering::Release);
    let mut zero_table = [0u32; 4];
    let applied_zero =
        unsafe { eng.apply_to_semantic_table(zero_table.as_mut_ptr().cast::<u8>(), None) };
    assert_eq!(applied_zero, 0);
    assert_eq!(zero_table, [0u32; 4]);
}

#[test]
fn reload_rejects_oversized_css_file() {
    let tmp = std::env::temp_dir().join(format!("phencord-theme-size-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let paths = PhencordPaths::from_root(tmp.clone());
    paths.ensure_dirs().unwrap();
    let big = vec![b'a'; (MAX_CSS_BYTES as usize) + 64];
    fs::write(paths.themes_dir.join("huge.theme.css"), &big).unwrap();

    let eng = ThemeEngine {
        active_file: RwLock::new(None),
        parsed: RwLock::new(None),
        plugin_css: RwLock::new(BTreeMap::new()),
        plugin_css_tokens: RwLock::new(BTreeMap::new()),
        plugin_tokens: RwLock::new(BTreeMap::new()),
        backdrop_drawn: AtomicBool::new(false),
        get_mut_fn: OnceLock::new(),
        get_mut_verified: AtomicBool::new(false),
        semantic_table_bytes: AtomicUsize::new(0),
    };
    let cfg = PhencordConfig {
        active_theme: Some("huge.theme.css".to_owned()),
        ..Default::default()
    };
    assert!(eng.reload_from_config(&paths, &cfg).is_err());

    let _ = fs::remove_dir_all(&tmp);
}
