//! M0 spike 4: can Slint show and filter 10,000 clipboard items quickly?
//!
//! Run on the test PC:
//!
//! ```text
//! cargo run --release -p deskmate-app --example list_spike            # try it by hand
//! cargo run --release -p deskmate-app --example list_spike -- --auto  # timed run, then exit
//! ```
//!
//! Each filter prints how long the search took, how long updating the list
//! took, and when the next frame had been drawn. The target is under 50 ms
//! from key press to drawn list, for every query. Memory is printed at the
//! end of an `--auto` run.

#[cfg(not(windows))]
fn main() {
    eprintln!("list_spike only runs on Windows.");
}

#[cfg(windows)]
fn main() -> Result<(), slint::PlatformError> {
    spike::run()
}

#[cfg(windows)]
#[allow(unsafe_code)] // Slint's generated code uses unsafe.
mod spike {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

    slint::slint! {
        #[edition = "1.19"]
        import { LineEdit, ListView } from "std-widgets.slint";

        export struct Row { text: string, source: string, age: string }

        export component SpikeWindow inherits Window {
            title: "Deskmate list spike";
            preferred-width: 420px;
            preferred-height: 560px;
            in property <[Row]> rows;
            in property <string> stats;
            callback filter(string);

            VerticalLayout {
                padding: 12px;
                spacing: 8px;
                search := LineEdit {
                    placeholder-text: "Search 10,000 items";
                    edited(text) => { root.filter(text); }
                }
                Text { text: root.stats; color: #666; }
                ListView {
                    for row in root.rows: Rectangle {
                        height: 52px;
                        VerticalLayout {
                            padding-left: 10px;
                            padding-right: 10px;
                            padding-top: 6px;
                            Text { text: row.text; overflow: elide; font-size: 13px; }
                            Text { text: row.source + " · " + row.age; color: #888; font-size: 11px; }
                        }
                        Rectangle { y: parent.height - 1px; height: 1px; background: #eee; }
                    }
                }
            }

            init => { search.focus(); }
        }
    }

    const ITEMS: usize = 10_000;
    const AUTO_QUERIES: &[&str] = &[
        "d",
        "de",
        "des",
        "desk",
        "deskmate",
        "deskmate dr",
        "",
        "zzz",
        "",
        "https",
        "q",
        "",
    ];

    struct Item {
        row: Row,
        lower: String,
    }

    fn sample_items() -> Vec<Item> {
        let words = [
            "deskmate",
            "draft",
            "invoice",
            "meeting",
            "password",
            "https://example.com/docs",
            "rust",
            "slint",
            "clipboard",
            "layout",
            "monitor",
            "quarterly",
            "report",
            "notes",
            "address",
            "phone",
        ];
        let sources = [
            "Notepad",
            "Edge",
            "Outlook",
            "Word",
            "Terminal",
            "Visual Studio Code",
        ];
        // A small fixed generator so every run sees the same items.
        let mut seed: u32 = 0x1234_5678;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize
        };
        (0..ITEMS)
            .map(|i| {
                let len = 4 + next() % 20;
                let text = (0..len)
                    .map(|_| words[next() % words.len()])
                    .collect::<Vec<_>>()
                    .join(" ");
                let row = Row {
                    text: SharedString::from(format!("{i}: {text}")),
                    source: sources[next() % sources.len()].into(),
                    age: format!("{} min ago", i / 3).into(),
                };
                let lower = row.text.to_lowercase();
                Item { row, lower }
            })
            .collect()
    }

    pub fn run() -> Result<(), slint::PlatformError> {
        let auto = std::env::args().any(|a| a == "--auto");
        let started = Instant::now();
        let items = Rc::new(sample_items());
        let model = Rc::new(VecModel::from(
            items.iter().map(|i| i.row.clone()).collect::<Vec<_>>(),
        ));
        let window = SpikeWindow::new()?;
        window.set_rows(ModelRc::from(model.clone()));
        window.set_stats(format!("{ITEMS} items").into());
        let results: Rc<RefCell<Vec<f64>>> = Rc::default();

        let filter = {
            let weak = window.as_weak();
            let items = items.clone();
            let model = model.clone();
            let results = results.clone();
            move |query: SharedString| {
                let t0 = Instant::now();
                let words: Vec<String> = query
                    .to_lowercase()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect();
                let rows: Vec<Row> = items
                    .iter()
                    .filter(|i| words.iter().all(|w| i.lower.contains(w.as_str())))
                    .map(|i| i.row.clone())
                    .collect();
                let search_ms = ms(t0);
                let count = rows.len();
                model.set_vec(rows);
                let update_ms = ms(t0);
                let weak = weak.clone();
                let results = results.clone();
                slint::Timer::single_shot(Duration::ZERO, move || {
                    let drawn_ms = ms(t0);
                    results.borrow_mut().push(drawn_ms);
                    let line = format!(
                        "{query:?}: {count} matches · search {search_ms:.1} ms · list {update_ms:.1} ms · drawn {drawn_ms:.1} ms"
                    );
                    println!("{line}");
                    if let Some(w) = weak.upgrade() {
                        w.set_stats(line.into());
                    }
                });
            }
        };
        window.on_filter(filter.clone());

        {
            let weak = window.as_weak();
            slint::Timer::single_shot(Duration::ZERO, move || {
                println!(
                    "window up {:.1} ms after start ({ITEMS} items)",
                    ms(started)
                );
                if !auto {
                    return;
                }
                // Run the queries one after another, leaving time for each frame.
                let step = Rc::new(std::cell::Cell::new(0usize));
                let timer = Rc::new(slint::Timer::default());
                let timer2 = timer.clone();
                timer.start(
                    slint::TimerMode::Repeated,
                    Duration::from_millis(250),
                    move || {
                        let i = step.get();
                        step.set(i + 1);
                        if let Some(q) = AUTO_QUERIES.get(i) {
                            filter(SharedString::from(*q));
                            return;
                        }
                        timer2.stop();
                        let all = results.borrow();
                        let worst = all.iter().copied().fold(0.0, f64::max);
                        println!("worst drawn time: {worst:.1} ms over {} queries", all.len());
                        if let Ok(m) = deskmate_platform::process::memory_usage() {
                            println!(
                                "memory: {:.1} MB private, {:.1} MB working set",
                                m.private_bytes as f64 / 1_048_576.0,
                                m.working_set as f64 / 1_048_576.0
                            );
                        }
                        if let Some(w) = weak.upgrade() {
                            let _ = w.hide();
                        }
                        let _ = slint::quit_event_loop();
                    },
                );
            });
        }

        window.run()
    }

    fn ms(since: Instant) -> f64 {
        since.elapsed().as_secs_f64() * 1000.0
    }
}
