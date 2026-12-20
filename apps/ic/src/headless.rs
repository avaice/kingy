//! headless 実行。画面はメモリの上、時間は仮の時間で、台本のキーを入れて走らせる。
//! 台本が終わった時点の画面を PNG にして、文字の報告を返す

use crate::env::{Env, parse_key};
use crate::host::{COLORS, Runner, SCRIPT_MAX, SPEC};
use ai::json::Value as Json;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use canvas::{BIG, Canvas, Face, Fonts, SMALL, encode_png};
use icecript::{HostError, Outcome, RunOptions, compile, render, run};
use kingy::ui::Key;

const FRAME_US: u64 = 1_000_000 / 30;
const TAIL_US: u64 = 100_000; // 最後の操作のあとに、結果が出るまで待つ時間
const DEFAULT_US: u64 = 1_000_000; // 操作がないときに走らせる時間
const MAX_US: u64 = 10 * 60 * 1_000_000;
const STEP_LIMIT: u64 = 20_000_000;
const SHOT_PATH: &str = "run/last.png";
const TEXTS_SHOWN: usize = 40;

#[derive(PartialEq)]
enum End {
    /// 台本が終わった（スクリプトはまだ動いていた）
    Scenario,
    /// input() が文字を待っているが、台本にもう入力がない
    Input,
}

struct Shown {
    x: u64,
    y: u64,
    w: u64,
    h: u64,
    color: u8,
    text: String,
}

struct Headless {
    canvas: Canvas,
    now: u64, // 仮の時間（マイクロ秒）
    end: u64,
    events: VecDeque<(u64, Key)>,
    frames: u32,
    ended: Option<End>,
    shown: Vec<Shown>,
}

impl Headless {
    fn release(&mut self, keys: &mut VecDeque<Key>) {
        while self.events.front().is_some_and(|(at, _)| *at <= self.now) {
            if let Some((_, key)) = self.events.pop_front() {
                keys.push_back(key);
            }
        }
    }

    fn advance(&mut self, us: u64, keys: &mut VecDeque<Key>) -> Result<(), HostError> {
        self.now += us;
        if self.now >= self.end {
            self.now = self.end;
            self.ended = Some(End::Scenario);
            return Err(HostError::Halt);
        }
        self.release(keys);
        Ok(())
    }
}

impl Env for Headless {
    fn size(&self) -> (u64, u64) {
        (self.canvas.width as u64, self.canvas.height as u64)
    }

    fn rect(&mut self, x: u64, y: u64, w: u64, h: u64, color: u8) {
        self.canvas.rect(x as usize, y as usize, w as usize, h as usize, color);
        // 塗りつぶされた文字は、見えていないので報告から外す
        self.shown.retain(|s| !(x <= s.x && y <= s.y && s.x + s.w <= x + w && s.y + s.h <= y + h));
    }

    fn text(&mut self, x: u64, y: u64, text: &str, color: u8, small: bool) {
        let end = self.canvas.text(x as usize, y as usize, text, color, small) as u64;
        if self.shown.len() >= 200 {
            self.shown.remove(0);
        }
        let h = if small { SMALL } else { BIG } as u64;
        self.shown.push(Shown { x, y, w: end.saturating_sub(x), h, color, text: text.to_string() });
    }

    fn pump(&mut self, keys: &mut VecDeque<Key>) {
        self.release(keys);
    }

    fn frame(&mut self, _graphical: bool, keys: &mut VecDeque<Key>) -> Result<(), HostError> {
        self.frames += 1;
        self.advance(FRAME_US, keys)
    }

    fn sleep(&mut self, ms: u64, keys: &mut VecDeque<Key>) -> Result<(), HostError> {
        self.advance(ms.saturating_mul(1000), keys)
    }

    fn wait_key(&mut self, keys: &mut VecDeque<Key>) -> Result<(), HostError> {
        self.release(keys);
        if !keys.is_empty() {
            return Ok(());
        }
        match self.events.front() {
            Some(&(at, _)) if at < self.end => {
                self.now = self.now.max(at);
                self.release(keys);
                Ok(())
            }
            _ => {
                self.ended = Some(End::Input);
                Err(HostError::Halt)
            }
        }
    }

    fn scoped(&mut self, f: &mut dyn FnMut()) {
        let target: *mut Headless = self;
        // 部品の描画は、この画面（self）に描く。f は self の外のものしか触らない
        kingy::with_target(unsafe { &mut *target }, f);
    }

    fn time(&self) -> f64 {
        self.now as f64 / 1_000_000.0
    }
}

impl kingy::DrawTarget for Headless {
    fn rect(&mut self, x: u64, y: u64, w: u64, h: u64, color: u8) {
        Env::rect(self, x, y, w, h, color);
    }

    fn print(&mut self, text: &[u8], x: u64, y: u64, color: u8, small: bool) -> u64 {
        Env::text(self, x, y, &String::from_utf8_lossy(text), color, small);
        0
    }

    fn fit(&self, text: &[u8], width: u64, small: bool) -> (usize, u64) {
        let (bytes, pixels) = self.canvas.fit(text, width.min(usize::MAX as u64) as usize, small);
        (bytes, pixels as u64)
    }

    fn size(&self) -> (u64, u64) {
        Env::size(self)
    }
}

// 台本（steps）から、キーを入れる時刻の並びと、走らせる長さ（マイクロ秒）を作る
//   "wait 500"（ミリ秒）  "key Left"  "key Left 3"（3 回）  "text abc"（1 文字ずつ入れる）
fn scenario(steps: &[Json]) -> Result<(VecDeque<(u64, Key)>, u64), String> {
    let mut events = VecDeque::new();
    let mut at = 0u64;
    for (i, step) in steps.iter().enumerate() {
        let bad = |why: &str| format!("steps[{i}]: {why}. steps are \"wait 500\", \"key Left\", \"key Left 3\" or \"text abc\"");
        let line = step.as_str().ok_or_else(|| bad("a step must be a string"))?;
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        match command {
            "wait" => {
                let ms: f64 = rest.trim().parse().map_err(|_| bad("wait needs milliseconds"))?;
                if ms < 0.0 {
                    return Err(bad("wait cannot be negative"));
                }
                at += (ms * 1000.0) as u64;
            }
            "key" => {
                let (name, times) = rest.trim().split_once(' ').unwrap_or((rest.trim(), "1"));
                let key = parse_key(name).ok_or_else(|| bad(&format!("unknown key \"{name}\" (a character, Space, Enter, Escape, Backspace, Delete, Tab, Up, Down, Left, Right or F1..F12)")))?;
                let times: u64 = times.trim().parse().map_err(|_| bad("key times must be a number"))?;
                for _ in 0..times.clamp(1, 1000) {
                    events.push_back((at, key));
                    at += FRAME_US; // 1 回ごとに 1 フレーム空ける
                }
            }
            "text" => {
                for c in rest.chars() {
                    if !c.is_ascii() {
                        return Err(bad(&format!("text can only type ASCII characters, got '{c}'")));
                    }
                    events.push_back((at, Key::Character(c as u8)));
                }
            }
            _ => return Err(bad(&format!("unknown step \"{command}\""))),
        }
    }
    let end = if steps.is_empty() { DEFAULT_US } else { at + TAIL_US };
    if end > MAX_US {
        return Err("the steps run longer than 10 minutes".to_string());
    }
    Ok((events, end))
}

fn read_font(size: usize) -> Option<Face> {
    let path = format!("system/fonts/font{size}.bin");
    let len = kingy::read_file(&path, &mut [])?;
    let mut data = alloc::vec![0; len];
    kingy::read_file(&path, &mut data)?;
    Face::new(data, size)
}

fn color_name(color: u8) -> &'static str {
    COLORS.iter().find(|(_, value)| *value == color as f64).map_or("?", |(name, _)| name)
}

fn shorten(text: &str, limit: usize) -> String {
    let flat = text.replace('\n', " ");
    if flat.chars().count() <= limit {
        return flat;
    }
    let cut: String = flat.chars().take(limit).collect();
    format!("{cut}...")
}

// リクエスト: {"path": "scripts/game.ic", "steps": ["wait 500", "key Left"]}。報告は文字列で返す
pub fn run_script(request: &[u8]) -> String {
    let Some(arguments) = core::str::from_utf8(request).ok().and_then(Json::parse) else {
        return "status: error\n\nerror: the request is not JSON\n".to_string();
    };
    let path = arguments.get("path").and_then(Json::as_str).unwrap_or("").trim_start_matches('/');
    if path.is_empty() {
        return "status: error\n\nerror: path is required, e.g. \"scripts/game.ic\"\n".to_string();
    }
    let steps = arguments.get("steps").map_or(&[][..], Json::items);
    let (events, end) = match scenario(steps) {
        Ok(scenario) => scenario,
        Err(message) => return format!("status: error\n\nerror: {message}\n"),
    };

    let first = path.split('/').next().unwrap_or("");
    if first.eq_ignore_ascii_case("system") || path.split('/').any(|part| part == "..") {
        return format!("status: error\n\nerror: cannot run \"{path}\"\n");
    }
    let file = path.rsplit('/').next().unwrap_or(path);
    let Some(size) = kingy::read_file(path, &mut []) else {
        return format!("status: error\n\nerror: cannot read {path}\nhint: list scripts/ with explorer.list_dir\n");
    };
    let mut bytes = alloc::vec![0; size.min(SCRIPT_MAX)];
    kingy::read_file(path, &mut bytes);
    let source = String::from_utf8_lossy(&bytes).into_owned();
    let program = match compile(&source, &SPEC) {
        Ok(program) => program,
        Err(errors) => return render(&errors, file, &source, &[]),
    };

    let (width, height) = kingy::screen_size();
    let fonts = Fonts { big: read_font(BIG), small: read_font(SMALL) };
    let fonts_loaded = fonts.big.is_some() && fonts.small.is_some();
    let env = Headless {
        canvas: Canvas::new(width as usize, height as usize, fonts),
        now: 0,
        end,
        events,
        frames: 0,
        ended: None,
        shown: Vec::new(),
    };
    let graphical = program.uses("frame");
    let mut runner = Runner::new(env, graphical, true);
    let mut seed = [0u8; 256];
    kingy::entropy(&mut seed);
    let seed = u64::from_le_bytes([seed[0], seed[1], seed[2], seed[3], seed[4], seed[5], seed[6], seed[7]]);
    let result = run(&program, &mut runner, &RunOptions { max_steps: STEP_LIMIT, seed });

    let output: Vec<String> = runner.output.iter().rev().take(10).rev().cloned().collect();
    let env = &runner.env;
    let failed = result.is_err();
    let mut report = match result {
        Ok(Outcome::Finished) => "status: finished\n".to_string(),
        Ok(Outcome::Halted) => match env.ended {
            Some(End::Scenario) => "status: stopped\nnote: the script was still running when the steps ended\n".to_string(),
            Some(End::Input) => "status: waiting_for_input\nnote: input() is waiting and the steps have no more text\n".to_string(),
            None => "status: exited\n".to_string(),
        },
        Err(error) => render(&[error], file, &source, &output),
    };
    report.push_str(&format!("time: {:.2}s, {} frames\n", env.now as f64 / 1e6, env.frames));

    kingy::create_dir("run");
    let png = encode_png(env.canvas.width, env.canvas.height, env.canvas.pixels());
    match kingy::write_file(SHOT_PATH, &png) {
        Some(()) => report.push_str(&format!("image: {SHOT_PATH} ({}x{})\n", env.canvas.width, env.canvas.height)),
        None => report.push_str("note: the screenshot could not be saved\n"),
    }
    if !fonts_loaded {
        report.push_str("note: fonts could not be loaded, so text is not drawn in the screenshot\n");
    }
    if !env.shown.is_empty() {
        report.push_str("screen text:\n");
        let skipped = env.shown.len().saturating_sub(TEXTS_SHOWN);
        for s in env.shown.iter().skip(skipped) {
            report.push_str(&format!("  ({},{}) {} \"{}\"\n", s.x, s.y, color_name(s.color), shorten(&s.text, 60)));
        }
    }
    if !failed && !output.is_empty() {
        report.push_str(&format!("output (last {}):\n", output.len()));
        for line in &output {
            report.push_str(&format!("  {}\n", shorten(line, 100)));
        }
    }
    report
}
