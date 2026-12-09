use super::{listing::Listing, Entry, EntryKind, ModeBits, Sheet, TextField};
use purrminal_remote::fileops::{self, NameError};

fn listing(names: impl Iterator<Item = String>) -> Listing {
    let mut listing = Listing::default();
    listing.replace(names.map(|name| Entry {
        path: format!("/work/{name}"), name, kind: EntryKind::File,
        mode: 0o100644, size: 42, modified: None,
    }).collect(), None);
    listing
}

fn rename(name: &str) -> Sheet {
    Sheet::Rename { path: "/work/old".into(), name: "old".into(), field: TextField::new(name), error: None }
}

fn mkdir(name: &str) -> Sheet {
    Sheet::Mkdir { field: TextField::new(name), error: None }
}

fn edit(sheet: &Sheet) -> Option<(&str, Option<&'static str>)> {
    match sheet {
        Sheet::Rename { field, error, .. } | Sheet::Mkdir { field, error } => Some((&field.text, *error)),
        _ => None,
    }
}

#[test]
fn name_sheets_use_all_current_entries_and_stop_at_the_first_collision() {
    let mut files = listing(["first", ".hidden", "旧"].into_iter().map(str::to_owned));
    assert_eq!(files.visible_len(), 2);
    let mut sheet = mkdir("  .hidden  ");
    let mut visits = 0;
    assert!(!sheet.prepare_name(files.names().inspect(|_| visits += 1)));
    assert_eq!(visits, 2);
    assert_eq!(edit(&sheet), Some(("  .hidden  ", Some(NameError::Exists.message()))));
    // Reusing an open sheet after a new listing must use its new siblings, not
    // reuse a stale collision result. A successful edit takes the trimmed name.
    files.replace(vec![], None);
    assert!(sheet.prepare_name(files.names()));
    assert_eq!(edit(&sheet), Some((".hidden", None)));
    let files = listing(["old", "new", "NEW", "新"].into_iter().map(str::to_owned));
    for (input, valid, visits, result) in [
        ("  old ", false, 0, "  old "), ("新", false, 4, "新"), ("new", false, 2, "new"),
        ("  New\t", true, 4, "New"), ("\u{3000}目录\u{3000}", true, 4, "目录"),
    ] {
        let mut sheet = rename(input);
        let mut count = 0;
        assert_eq!(sheet.prepare_name(files.names().inspect(|_| count += 1)), valid);
        assert_eq!(count, visits);
        assert_eq!(edit(&sheet).unwrap().0, result);
    }
}

#[test]
fn local_name_errors_and_other_sheets_never_visit_siblings() {
    let no_visits = || -> &'static str { panic!("sheet must not enumerate directory names") };
    for (s, error) in [
        (" \t", NameError::Empty), ("/", NameError::Slash), ("a\0b", NameError::Slash),
        (" . ", NameError::Dots), ("..", NameError::Dots), (" old ", NameError::Unchanged),
    ] {
        let mut sheet = rename(s);
        assert!(!sheet.prepare_name(std::iter::repeat_with(no_visits)));
        assert_eq!(edit(&sheet), Some((s, Some(error.message()))));
    }
    for case in [2, 3, 4, 5] {
        let mut sheet = example(case);
        assert!(sheet.prepare_name(std::iter::repeat_with(no_visits)));
    }
}

fn example(case: usize) -> Sheet {
    match case {
        0 => rename(" next-报告.log "),
        1 => mkdir(".报表-4095.log"),
        2 => Sheet::Delete { path: "/work/old".into(), name: "old".into(), is_dir: false },
        3 => Sheet::Chmod { path: "/work/old".into(), name: "old".into(), bits: ModeBits(0o644),
            original: ModeBits(0o644), cursor: (0, 0) },
        4 => Sheet::Preview { path: "/work/old".into(), name: "old".into(), size: 42, content: None },
        5 => Sheet::UploadPath { field: TextField::new("local"), error: None },
        _ => unreachable!(),
    }
}

// The former pre-dispatch directory work in submit_sheet, including the
// temporary borrowed view, owned clones, and second borrowed view.
fn eager(sheet: &mut Sheet, files: &Listing) -> bool {
    let view: Vec<&str> = files.names().collect();
    let owned: Vec<String> = view.into_iter().map(String::from).collect();
    let names: Vec<&str> = owned.iter().map(String::as_str).collect();
    let (field, current, error) = match sheet {
        Sheet::Rename { field, name, error, .. } => (field, Some(name.as_str()), error),
        Sheet::Mkdir { field, error } => (field, None, error),
        _ => return true,
    };
    match fileops::validate_name(&field.text, &names, current) {
        Ok(new) => { field.text = new; *error = None; true }
        Err(e) => { *error = Some(e.message()); false }
    }
}

#[test]
#[ignore = "explicit optimized SFTP sheet preparation benchmark"]
fn compare_directory_preparation_before_sheet_dispatch() {
    use std::{hint::black_box, time::Instant};
    let files = listing((0..4096).map(|i| format!("{}报表-{i:04}.log", if i % 5 == 0 { "." } else { "" })));
    for case in 0..6 {
        let (mut a, mut b) = (example(case), example(case));
        assert_eq!(eager(&mut a, &files), b.prepare_name(files.names()));
        assert_eq!(edit(&a), edit(&b));
    }
    // Separate the name-checking sheets (full scans) from a representative
    // mix. Excludes sheet construction, network, filesystem work and GPUI.
    for (label, cases) in [("rename+mkdir", &[0, 1][..]), ("rename+mkdir+delete+chmod", &[0, 1, 2, 3][..])] {
        let mut samples: [Vec<u128>; 2] = Default::default();
        for round in 0..9 {
            for mode in [round % 2, (round + 1) % 2] {
                let mut batch: Vec<_> = (0..64).map(|i| example(cases[i % cases.len()])).collect();
                let t = Instant::now();
                for sheet in black_box(&mut batch) {
                    let ok = if mode == 0 { eager(sheet, black_box(&files)) }
                        else { sheet.prepare_name(black_box(&files).names()) };
                    black_box((ok, &*sheet));
                }
                samples[mode].push(t.elapsed().as_nanos() / batch.len() as u128);
            }
        }
        samples.iter_mut().for_each(|v| v.sort_unstable());
        eprintln!("4096 SFTP entries, {label}: median ns/sheet prep: eager {}, streamed {}", samples[0][4], samples[1][4]);
    }
}
