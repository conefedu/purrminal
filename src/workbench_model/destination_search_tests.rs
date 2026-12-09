use super::*;

fn destination(tab: u64, pane: Option<usize>, title: DestinationTitle) -> Destination {
    let target = match pane {
        None => Target::Tab { tab, pane: tab * 4 },
        Some(n) => Target::Pane { tab, pane: tab * 4 + n as u64 },
    };
    Destination {
        target, title, location: match pane {
            None => format!("Tab {tab:02}  ·  3 panes"),
            Some(n) => format!("Tab {tab:02}  ·  Pane {n:02}"),
        },
        parent_label: pane.map(|_| format!("Project {tab:02}")),
        tab_number: tab as usize, pane_number: pane, pane_count: 3,
    }
}

#[test]
fn sessions_search_deletes_a_whole_character_before_restoring_the_target() {
    let tab = destination(7, None, DestinationTitle::Literal("东区".into()));
    let target = tab.target;
    for forward in [false, true] {
        let mut deck = Deck::new(11, Locale::SimplifiedChinese);
        deck.set_scope(Scope::Sessions, vec![tab.clone()]);
        deck.search.insert("东区👩🏽‍💻");
        deck.reset();
        assert!(deck.destination_rows().is_empty());
        if forward { deck.search.move_to("left", false); }
        assert!(deck.search.delete(forward));
        deck.reset(); // Same commit-and-refresh path as the Sessions keyboard handler.
        assert_eq!(deck.search.text(), "东区");
        assert_eq!(deck.preview_target(), Some(target));
        assert_eq!(deck.choice(), Some(Choice::Jump(target)));
    }
}

#[test]
fn committed_query_and_scope_snapshot_are_independent_of_navigation_and_preedit() {
    let named = |tab, name: &str| destination(tab, None, DestinationTitle::Literal(name.into()));
    let rows = vec![named(1, "east"), named(2, "west"), named(3, "east")];
    let (a, b, c) = (rows[0].target, rows[1].target, rows[2].target);
    let mut d = Deck::new(4, Locale::English);
    d.set_scope(Scope::Sessions, rows);
    let visible = |d: &Deck| d.destination_rows().into_iter()
        .map(|row| (row.destination.target, row.selected)).collect::<Vec<_>>();
    d.search.insert("east");
    assert_eq!(visible(&d), [(a, true), (c, false)]);
    d.bump(1);
    assert_eq!(d.choice(), Some(Choice::Jump(c)));
    d.search.select_all();
    d.search.composition.mark("west", None);
    assert_eq!(visible(&d), [(a, false), (c, true)]);
    assert_eq!(d.preview_target(), Some(c));
    assert_eq!(d.choice(), None);
    d.search.commit(None, "west"); // Same byte length; no selection reset yet.
    assert_eq!(visible(&d), [(b, false)]);
    assert_eq!(d.preview_target(), None);
    d.bump_page(false);
    assert_eq!(d.choice(), Some(Choice::Jump(b)));
    for (query, expected) in [("none", vec![]), ("  ", vec![a, b, c]), ("west", vec![b])] {
        d.search.select_all();
        d.search.insert(query);
        assert_eq!(visible(&d).into_iter().map(|(t, _)| t).collect::<Vec<_>>(), expected);
    }

    // Reopen a shorter snapshot with the same committed query. Old row
    // indices and target identities must not be reusable here.
    let new = named(12, "west");
    let target = new.target;
    d.set_scope(Scope::Actions, vec![]);
    d.set_scope(Scope::Sessions, vec![new]);
    d.search.insert("west");
    assert_eq!(visible(&d), [(target, true)]);
    assert_eq!(d.choice(), Some(Choice::Jump(target)));
}

#[test]
#[ignore = "optimized CPU timing of the Sessions workbench model, not GUI latency"]
fn time_destination_search() {
    use std::{hint::black_box, time::Instant};

    let mut d = Deck::new(1, Locale::SimplifiedChinese);
    let mut snapshot = Vec::new();
    for tab in 1..=16 {
        snapshot.push(destination(tab, None, DestinationTitle::Literal(format!("Project {tab:02}"))));
        for pane in 1..=3 {
            let title = match (tab as usize + pane) % 4 {
                0 => DestinationTitle::Untitled,
                1 => DestinationTitle::Literal("Build 日志".into()),
                2 => DestinationTitle::Literal("Build shell".into()),
                _ => DestinationTitle::Literal("服务日志".into()),
            };
            snapshot.push(destination(tab, Some(pane), title));
        }
    }
    d.set_scope(Scope::Sessions, snapshot);
    let queries = ["build", "日志", "pane 02", "tab 09", "未命名", "tab 99", ""];
    for navigate in [false, true] {
        let steps = if navigate { 8 } else { 1 };
        let rounds = 48;
        let mut checksum = 0u64;
        let start = Instant::now();
        for _ in 0..rounds {
            for q in black_box(&queries) {
                d.search.select_all();
                assert!(d.search.insert(q));
                d.reset();
                for i in 0..steps {
                    if navigate {
                        if i % 4 == 3 { d.bump_page(true); } else { d.bump(1); }
                    }
                    let rows = black_box(d.destination_rows());
                    let selected = rows.iter().find(|row| row.selected).map(|row| row.destination.target);
                    if navigate && selected.is_some() {
                        // The next-frame reveal guard checks this choice after navigation.
                        assert_eq!(black_box(d.choice()), selected.map(Choice::Jump));
                    }
                    let identity = match selected {
                        Some(Target::Tab { tab, pane }) => tab * 256 + pane,
                        Some(Target::Pane { tab, pane }) => 65_536 + tab * 256 + pane,
                        None => 0,
                    };
                    checksum = checksum.wrapping_mul(31).wrapping_add(identity + rows.len() as u64);
                }
            }
        }
        let ns = start.elapsed().as_nanos() as f64 / (rounds * queries.len() * steps) as f64;
        println!("sessions-model navigation={navigate}: {ns:.1} ns/step, checksum={checksum:016x}");
    }
}
