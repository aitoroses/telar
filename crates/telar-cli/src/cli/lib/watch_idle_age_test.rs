use super::Streams;
use super::args::Format;
use super::case_view::layout;
use super::home::Terminal;
use super::watch::{WatchFlow, WatchFrame, WatchSource, run_loop_with, status_key};
use core::cell::{Cell, RefCell};
use telar_core::case::Refusal;
use telar_core::world::TimestampMs;
use telar_powers::process::ExitCode;
use telar_view::doc::{StatusDoc, StatusIdleDoc, StatusWaitingDoc};
use telar_view::render;

const NOW: i64 = 1_796_800_000_000;

fn idle(case: &str, since_ms: i64, age_ms: i64) -> StatusIdleDoc {
    StatusIdleDoc {
        case: case.to_owned(),
        instance: None,
        protocol: String::from("chat"),
        state: String::from("open"),
        title: String::from("Idle room"),
        since_ms,
        age_ms,
    }
}

fn waiting(case: &str, target: &str) -> StatusWaitingDoc {
    StatusWaitingDoc {
        targets: vec![target.to_owned()],
        case: case.to_owned(),
        instance: None,
        protocol: String::from("work"),
        state: String::from("building"),
        title: format!("Work {case}"),
        missing: format!("waiting on {target}"),
        since_ms: NOW - 60_000,
        age_ms: 60_000,
    }
}

fn doc(first: (i64, i64), second: (i64, i64)) -> StatusDoc {
    StatusDoc {
        format: StatusDoc::FORMAT,
        multi_instance: false,
        instances: Vec::new(),
        your_turn: Vec::new(),
        stuck: Vec::new(),
        running: Vec::new(),
        waiting: vec![
            waiting("c-000006", "c-000005"),
            waiting("c-000009", "c-000008"),
        ],
        idle: vec![
            idle("c-000005", first.0, first.1),
            idle("c-000008", second.0, second.1),
        ],
        since: None,
        next: Vec::new(),
    }
}

struct Script<'a> {
    doc: &'a RefCell<StatusDoc>,
    steps: Vec<StatusDoc>,
    wakes: &'a Cell<usize>,
}

impl WatchSource for Script<'_> {
    fn wait_change(&mut self) -> Result<bool, Refusal> {
        self.wakes.set(self.wakes.get().saturating_add(1));
        if self.steps.is_empty() {
            return Ok(false);
        }
        *self.doc.borrow_mut() = self.steps.remove(0);
        Ok(true)
    }
}

struct Run {
    wakes: usize,
    renders: usize,
    frames: Vec<String>,
}

fn watch(initial: StatusDoc, steps: Vec<StatusDoc>) -> Run {
    let current = RefCell::new(initial);
    let wakes = Cell::new(0_usize);
    let renders = Cell::new(0_usize);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let terminal = Terminal::default();
    let mut streams = Streams::new(&mut out, &mut err, Format::Text);
    let source = Script {
        doc: &current,
        steps,
        wakes: &wakes,
    };
    let code = run_loop_with(Some(source), Format::Text, &terminal, &mut streams, |_| {
        renders.set(renders.get().saturating_add(1));
        let doc = current.borrow();
        let lines = render::status_summary(&doc, &layout(&terminal, TimestampMs::new(NOW)));
        let mut text = render::plain(&lines);
        text.push('\u{1e}');
        Ok(Ok(WatchFrame {
            key: status_key(&doc)?,
            output: text.into_bytes(),
            flow: WatchFlow::Continue,
        }))
    })
    .unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    let frames = String::from_utf8(out)
        .unwrap()
        .split('\u{1e}')
        .filter(|frame| !frame.is_empty())
        .map(str::to_owned)
        .collect();
    Run {
        wakes: wakes.get(),
        renders: renders.get(),
        frames,
    }
}

#[test]
fn an_age_only_notification_redraws_nothing_and_a_new_step_shows_its_age() {
    let start = doc((NOW - 240_000, 240_000), (NOW - 7_000_000, 7_000_000));
    let aged = doc((NOW - 240_000, 300_000), (NOW - 7_000_000, 7_060_000));
    let stepped = doc((NOW - 30_000, 30_000), (NOW - 7_000_000, 7_060_000));
    let run = watch(start, vec![aged, stepped]);
    assert_eq!(run.wakes, 3);
    assert_eq!(run.renders, 3);
    assert_eq!(run.frames.len(), 2, "{:?}", run.frames);
    assert!(
        run.frames[0].contains("open · last step 4m ago"),
        "{}",
        run.frames[0]
    );
    assert!(
        run.frames[1].contains("open · last step 30s ago"),
        "{}",
        run.frames[1]
    );
    assert!(
        run.frames[1].contains("open · last step 1h57m ago"),
        "{}",
        run.frames[1]
    );
}
