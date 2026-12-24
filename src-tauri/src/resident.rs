//! 常駐（メニューバー／トレイ）の判断と部品のうち、Tauri に依らない部分。
//!
//! - アイコンの3状態（オン／オフ／問題あり）と、その絵（RGBA）
//! - 起動時に窓を出すかどうかの判断
//! - メニューの文言（日英の小さな対応表）
//! - 「初めて音が鳴った」を1回だけ設定へ書く仕組み
//!
//! Tauri の窓・メニュー・トレイへのつなぎ込みは `tray.rs`。ここは打鍵の内容を一切扱わない
//! （入るのは「オンか」「許可があるか」「音声デバイスが使えるか」「音が鳴ったか」の真偽だけ）。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::settings::Language;
use crate::state::AppState;

// ============================================================================
// アイコンの状態
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconState {
    On,
    Off,
    /// 入力監視が未許可、または音声デバイスの初期化に失敗している。オン／オフより優先して見せる。
    Problem,
}

/// アイコンの状態を決める。問題があれば、オンでもオフでも「問題あり」。
pub fn icon_state(enabled: bool, input_permission_ok: bool, audio_ok: bool) -> IconState {
    if !input_permission_ok || !audio_ok {
        IconState::Problem
    } else if enabled {
        IconState::On
    } else {
        IconState::Off
    }
}

/// 起動時に窓を出す条件の名前（ログに出す）。名前だけで、打鍵の内容は含まない。
pub const REASON_FIRST_SOUND_NOT_DONE: &str = "first_sound_not_done";
pub const REASON_INPUT_PERMISSION_MISSING: &str = "input_permission_missing";
pub const REASON_AUDIO_INIT_FAILED: &str = "audio_init_failed";
pub const REASON_RESTARTED_FROM_WINDOW: &str = "restarted_from_window";

/// 起動時に窓を出す条件のうち、当たっているものの名前。空なら窓は出さずに常駐だけする。
/// 出すのは、初めて音が鳴るまで／入力監視が未許可／音声デバイスの初期化に失敗／
/// 窓のボタンから起動し直された（`restarted_from_window`）、のどれか。
pub fn launch_window_reasons(
    first_sound_done: bool,
    input_permission_ok: bool,
    audio_ok: bool,
    restarted_from_window: bool,
) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    if !first_sound_done {
        reasons.push(REASON_FIRST_SOUND_NOT_DONE);
    }
    if !input_permission_ok {
        reasons.push(REASON_INPUT_PERMISSION_MISSING);
    }
    if !audio_ok {
        reasons.push(REASON_AUDIO_INIT_FAILED);
    }
    if restarted_from_window {
        reasons.push(REASON_RESTARTED_FROM_WINDOW);
    }
    reasons
}

// ============================================================================
// 「次の起動では窓を出す」印
// ============================================================================

/// 印のファイル名（設定フォルダの中）。設定（settings.json）には入れない。次の起動で1回読んで消すだけの
/// 使い捨てで、設定の形（版・画面とのやり取り）を変えずに済ませるため。
pub const SHOW_WINDOW_MARK_FILE_NAME: &str = "show_window_next_launch";

/// 窓のボタンから起動し直す直前に呼ぶ。次の起動で窓を出すための印を設定フォルダに残す。
pub fn mark_show_window_next_launch(config_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(config_dir)?;
    std::fs::write(config_dir.join(SHOW_WINDOW_MARK_FILE_NAME), b"1")
}

/// 印があれば消して `true` を返す。起動のたびに必ず1回呼ぶ（印を残したままにすると、次の起動でも窓が出てしまう）。
/// フォルダが分からない・印がない・消せないときは `false`。
/// 「消せた」を「印があった」とみなす（`remove_file` の成功だけで判断する）。消せなかったときは窓を出さない側に
/// 倒れ、印が残って次の起動でも窓が出続ける事故より、窓が出ない方を選ぶ。
pub fn take_show_window_mark(config_dir: Option<&Path>) -> bool {
    config_dir.map(|dir| std::fs::remove_file(dir.join(SHOW_WINDOW_MARK_FILE_NAME)).is_ok()).unwrap_or(false)
}

/// 起動時に窓を出すかを決める。印は、ほかの条件に当たっていても必ず消す（読んで消す順序を守るため、
/// 先に印を取り出してから判断に渡す）。窓を出すときは、どの条件で出したかをログに1行出す
/// （窓が出た原因を後から追えるようにするため。条件の名前だけで、キーの位置や時刻は出さない）。
pub fn decide_window_at_launch(
    config_dir: Option<&Path>,
    first_sound_done: bool,
    input_permission_ok: bool,
    audio_ok: bool,
) -> bool {
    let restarted_from_window = take_show_window_mark(config_dir);
    let reasons = launch_window_reasons(first_sound_done, input_permission_ok, audio_ok, restarted_from_window);
    if !reasons.is_empty() {
        println!("[drumclack] 起動時に設定の窓を出しました。条件: {}", reasons.join(","));
    }
    !reasons.is_empty()
}

// ---- アイコンの絵 ------------------------------------------------------------------------------
//
// 調整するときは下の定数を変える（絵そのものは `icon_rgba`）。
//  - Mac はテンプレート画像として使うため、色は無視され、形（透明度）だけが使われる。
//  - Windows は色がそのまま出る。

pub const ICON_SIZE: u32 = 32;
/// Windows のトレイで使う色（RGB）。明るい背景でも暗い背景でも見える中間の色にしてある。
const ICON_COLOR_ON: [u8; 3] = [46, 158, 91];
const ICON_COLOR_OFF: [u8; 3] = [128, 128, 128];
const ICON_COLOR_PROBLEM: [u8; 3] = [200, 95, 10];

/// 横から見たドラムの形（ピクセル）。上下の縁は楕円の弧、左右は縦の直線。
struct DrumShape {
    /// 左右の中心から側面までの幅。
    half_width: f32,
    /// 上下の縁のふくらみ。
    rim_height: f32,
    /// 側面の上端と下端の y。
    top: f32,
    bottom: f32,
}

const DRUM_ON: DrumShape = DrumShape { half_width: 11.0, rim_height: 3.6, top: 15.0, bottom: 24.0 };
/// 「オフ」は、この形を中心にした `DRUM_OFF_LINE_WIDTH` の太さの線で描く。
const DRUM_OFF: DrumShape = DrumShape { half_width: 9.8, rim_height: 3.0, top: 15.0, bottom: 23.8 };
const DRUM_OFF_LINE_WIDTH: f32 = 2.4;
/// 「問題あり」はスティックを描かない分、大きくしてある。
const DRUM_PROBLEM: DrumShape = DrumShape { half_width: 12.0, rim_height: 4.0, top: 9.0, bottom: 24.5 };

/// スティック2本の両端（ピクセル。外側の端, ドラム側の端）と太さ。オンとオフで描く。
const STICKS: [((f32, f32), (f32, f32)); 2] = [((5.5, 3.5), (13.0, 9.4)), ((26.5, 3.5), (19.0, 9.4))];
const STICK_WIDTH: f32 = 2.4;

/// 「問題あり」のドラムから抜く「！」の位置（ピクセル。x の範囲, y の範囲）。
/// 幅6pxの太さにして、小さい表示でもオンのドラムと取り違えにくくしてある。
const BANG_BAR: ((f32, f32), (f32, f32)) = ((13.0, 19.0), (8.0, 18.0));
const BANG_DOT: ((f32, f32), (f32, f32)) = ((13.0, 19.0), (20.5, 25.0));

/// 上下の縁の弧を何本の直線に分けて測るか。
const RIM_SEGMENTS: usize = 32;

/// 点から線分までの距離。
fn distance_to_segment((x, y): (f32, f32), (ax, ay): (f32, f32), (bx, by): (f32, f32)) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let along = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (x - ax - along * dx).hypot(y - ay - along * dy)
}

impl DrumShape {
    /// 点から輪郭までの距離。ドラムの内側は負の値で返す。
    fn signed_distance(&self, point: (f32, f32)) -> f32 {
        let center = ICON_SIZE as f32 / 2.0;
        // 右端から左端までの弧。`side` は上の縁なら -1、下の縁なら 1。
        let rim = |y: f32, side: f32, i: usize| {
            let angle = std::f32::consts::PI * i as f32 / RIM_SEGMENTS as f32;
            (center + self.half_width * angle.cos(), y + side * self.rim_height * angle.sin())
        };

        // 輪郭（左右の側面と上下の縁）のうち、いちばん近い所までの距離。
        let (left, right) = (center - self.half_width, center + self.half_width);
        let mut distance = distance_to_segment(point, (left, self.top), (left, self.bottom))
            .min(distance_to_segment(point, (right, self.top), (right, self.bottom)));
        for (y, side) in [(self.top, -1.0), (self.bottom, 1.0)] {
            for i in 0..RIM_SEGMENTS {
                distance = distance.min(distance_to_segment(point, rim(y, side, i), rim(y, side, i + 1)));
            }
        }

        // 側面の範囲からはみ出した高さが、その x での縁のふくらみに収まっていれば内側。
        let across = (point.0 - center) / self.half_width;
        let beyond = (self.top - point.1).max(point.1 - self.bottom);
        let inside = across.abs() < 1.0 && beyond < self.rim_height * (1.0 - across * across).sqrt();
        if inside {
            -distance
        } else {
            distance
        }
    }
}

/// 輪郭までの距離（内側が負）を、画素を塗る割合に変える。縁は1ピクセルほどなだらかになる。
fn coverage_from_distance(distance: f32) -> f32 {
    (0.5 - distance).clamp(0.0, 1.0)
}

/// 画素（中心の座標で渡す）のうち、四角に重なる面積の割合。
fn rect_coverage(rect: ((f32, f32), (f32, f32)), (x, y): (f32, f32)) -> f32 {
    let overlap = |(from, to): (f32, f32), at: f32| ((at + 0.5).min(to) - (at - 0.5).max(from)).max(0.0);
    overlap(rect.0, x) * overlap(rect.1, y)
}

/// 状態ごとのアイコン（`ICON_SIZE` 四方の RGBA）。
///  - オン: 塗りつぶしたドラムとスティック2本
///  - オフ: 輪郭だけのドラム（中が抜けている）とスティック2本
///  - 問題あり: スティックなしの大きめのドラムに「！」が抜けている
pub fn icon_rgba(state: IconState) -> Vec<u8> {
    let color = match state {
        IconState::On => ICON_COLOR_ON,
        IconState::Off => ICON_COLOR_OFF,
        IconState::Problem => ICON_COLOR_PROBLEM,
    };
    let sticks = |point| {
        let nearest = STICKS.iter().map(|&(from, to)| distance_to_segment(point, from, to)).fold(f32::MAX, f32::min);
        coverage_from_distance(nearest - STICK_WIDTH / 2.0)
    };
    let mut pixels = Vec::with_capacity((ICON_SIZE * ICON_SIZE * 4) as usize);
    for row in 0..ICON_SIZE {
        for col in 0..ICON_SIZE {
            let point = (col as f32 + 0.5, row as f32 + 0.5);
            let coverage = match state {
                IconState::On => coverage_from_distance(DRUM_ON.signed_distance(point)).max(sticks(point)),
                IconState::Off => {
                    let line = DRUM_OFF.signed_distance(point).abs() - DRUM_OFF_LINE_WIDTH / 2.0;
                    coverage_from_distance(line).max(sticks(point))
                }
                IconState::Problem => {
                    let bang = rect_coverage(BANG_BAR, point) + rect_coverage(BANG_DOT, point);
                    coverage_from_distance(DRUM_PROBLEM.signed_distance(point)) * (1.0 - bang)
                }
            };
            pixels.extend_from_slice(&[color[0], color[1], color[2], (coverage * 255.0).round() as u8]);
        }
    }
    pixels
}

// ============================================================================
// メニューの文言（日英）
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuLang {
    Ja,
    En,
}

/// 設定の言語（auto / ja / en）から、メニューの言語を決める。`auto` は OS の言語で、
/// 日本語なら日本語、それ以外は英語（画面側の `resolveAuto` と同じ規則）。
pub fn resolve_menu_lang(language: Language, os_locale: Option<&str>) -> MenuLang {
    match language {
        Language::Ja => MenuLang::Ja,
        Language::En => MenuLang::En,
        Language::Auto => {
            let is_japanese = os_locale.map(|l| l.to_ascii_lowercase().starts_with("ja")).unwrap_or(false);
            if is_japanese {
                MenuLang::Ja
            } else {
                MenuLang::En
            }
        }
    }
}

/// メニュー5項目の文言。
pub struct MenuText {
    pub enabled: &'static str,
    pub open_settings: &'static str,
    pub open_play: &'static str,
    pub launch_at_login: &'static str,
    pub quit: &'static str,
    /// トレイのツールチップ（状態つき）。
    pub tooltip_on: &'static str,
    pub tooltip_off: &'static str,
    pub tooltip_problem: &'static str,
}

impl MenuText {
    pub fn tooltip(&self, state: IconState) -> &'static str {
        match state {
            IconState::On => self.tooltip_on,
            IconState::Off => self.tooltip_off,
            IconState::Problem => self.tooltip_problem,
        }
    }
}

pub fn menu_text(lang: MenuLang) -> &'static MenuText {
    static JA: MenuText = MenuText {
        enabled: "オン",
        open_settings: "設定を開く",
        open_play: "演奏モードを開く",
        launch_at_login: "ログイン時に起動",
        quit: "終了",
        tooltip_on: "Drumclack: オン",
        tooltip_off: "Drumclack: オフ",
        tooltip_problem: "Drumclack: 問題あり（設定を開いて確認）",
    };
    static EN: MenuText = MenuText {
        enabled: "On",
        open_settings: "Open Settings",
        open_play: "Open Play Mode",
        launch_at_login: "Launch at Login",
        quit: "Quit",
        tooltip_on: "Drumclack: On",
        tooltip_off: "Drumclack: Off",
        tooltip_problem: "Drumclack: Problem (open Settings to check)",
    };
    match lang {
        MenuLang::Ja => &JA,
        MenuLang::En => &EN,
    }
}

// ============================================================================
// 「初めて音が鳴った」を1回だけ書く
// ============================================================================

/// 「音が鳴った」を見張り、最初の1回だけ `on_first`（保存）を呼ぶ。保存に成功したら、2回目以降は何もしない。
/// 保存に失敗した（`on_first` が `false` を返した）ときは、次に見たときにもう一度試す。
/// すでに `first_sound_done` が真で起動したときは、最初から何もしない（ファイルを書き直さない）。
pub struct FirstSoundGate {
    done: AtomicBool,
    on_first: Box<dyn Fn() -> bool + Send + Sync>,
}

impl FirstSoundGate {
    /// `on_first` は保存して、成功したかを返す。
    pub fn new(already_done: bool, on_first: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self { done: AtomicBool::new(already_done), on_first: Box::new(on_first) }
    }

    /// 今までに音が鳴ったか（`played`）を渡す。鳴っていて、まだ保存できていなければ保存を試みる。
    pub fn observe(&self, played: bool) {
        if played && !self.done.swap(true, Ordering::SeqCst) && !(self.on_first)() {
            self.done.store(false, Ordering::SeqCst);
        }
    }
}

/// 見張り1回分。エンジンが実際に音を鳴らした記録があるかを見て、ゲートへ渡す。
/// 見るのは「鳴ったか」の真偽だけ（打鍵の内容・時刻は扱わない）。
pub fn watch_first_sound(state: &AppState, gate: &FirstSoundGate) {
    gate.observe(state.last_play_ms().is_some());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::AudioEngine;
    use crate::drums::build_free_kit;
    use crate::settings_store::{load, SettingsStore};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU32;
    use std::sync::Arc;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "drumclack-resident-test-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn engine() -> Arc<AudioEngine> {
        Arc::new(AudioEngine::new(build_free_kit(48_000), 48_000))
    }

    fn settings_file(dir: &TempDir) -> PathBuf {
        dir.0.join("settings.json")
    }

    // ---- オン／オフの保存と読み直し ----

    #[test]
    fn on_off_survives_saving_and_reopening() {
        let dir = TempDir::new();
        let store = SettingsStore::open(Some(dir.0.clone()), Some(engine()));
        assert!(store.get().settings.enabled, "既定はオン");

        store.set_enabled(false);
        drop(store);
        let reopened = SettingsStore::open(Some(dir.0.clone()), Some(engine()));
        assert!(!reopened.get().settings.enabled, "オフにして保存→読み直しでもオフのまま");
        assert!(!load(&dir.0).settings.enabled, "ファイルにもオフが書かれている");

        reopened.set_enabled(true);
        drop(reopened);
        let again = SettingsStore::open(Some(dir.0.clone()), Some(engine()));
        assert!(again.get().settings.enabled, "オンに戻して保存→読み直しでオン");
    }

    #[test]
    fn menu_toggle_changes_what_the_key_listener_reads() {
        // メニューのオン／オフは、キー監視が読む値（LiveAssignments）に届く。監視そのものは止めない。
        use crate::assignment::LiveAssignments;
        use crate::key_position::KeyPosition;
        let live = Arc::new(LiveAssignments::new());
        let store = SettingsStore::open_with(None, Some(engine()), live.clone());
        let key = KeyPosition::from_code_name("KeyA").expect("KeyA は知っているキー");
        assert!(live.sound_name_for_key(key).is_some());
        store.set_enabled(false);
        assert!(live.sound_name_for_key(key).is_none(), "オフの間は音の名前が返らない（発音の直前で捨てる）");
        store.set_enabled(true);
        assert!(live.sound_name_for_key(key).is_some());
    }

    // ---- first_sound_done を1回だけ書く ----

    /// 本番と同じ配線（ゲート → ストアの mark_first_sound_done）で、書き込みの回数を数える。
    fn gate_writing_to(store: Arc<SettingsStore>, already_done: bool) -> FirstSoundGate {
        FirstSoundGate::new(already_done, move || !store.mark_first_sound_done().save_failed)
    }

    #[test]
    fn first_sound_done_is_written_once_when_the_first_sound_plays() {
        let dir = TempDir::new();
        let store = Arc::new(SettingsStore::open(Some(dir.0.clone()), Some(engine())));
        let gate = gate_writing_to(store.clone(), false);

        gate.observe(false);
        assert!(!settings_file(&dir).exists(), "鳴る前は何も書かない");
        assert!(!store.get().settings.first_sound_done);

        gate.observe(true);
        assert!(load(&dir.0).settings.first_sound_done, "最初に鳴ったとき、真で保存される");

        // 2回目以降は書かない: ファイルを消しておき、何度鳴っても作り直されないことで確かめる。
        fs::remove_file(settings_file(&dir)).unwrap();
        gate.observe(true);
        gate.observe(true);
        assert!(!settings_file(&dir).exists(), "2回目以降の発音ではファイルを書かない");
    }

    #[test]
    fn nothing_is_written_when_first_sound_was_already_done() {
        let dir = TempDir::new();
        let store = Arc::new(SettingsStore::open(Some(dir.0.clone()), Some(engine())));
        store.mark_first_sound_done();
        fs::remove_file(settings_file(&dir)).unwrap();

        // 保存済みの値を読んで起動し直したとき（already_done = true）は、鳴っても書かない。
        let gate = gate_writing_to(store, true);
        gate.observe(true);
        assert!(!settings_file(&dir).exists());
    }

    #[test]
    fn gate_calls_back_exactly_once_however_often_it_is_told() {
        use std::sync::atomic::AtomicUsize;
        let count = Arc::new(AtomicUsize::new(0));
        let counter = count.clone();
        let gate = FirstSoundGate::new(false, move || {
            counter.fetch_add(1, Ordering::SeqCst);
            true
        });
        for _ in 0..5 {
            gate.observe(false);
        }
        assert_eq!(count.load(Ordering::SeqCst), 0);
        for _ in 0..5 {
            gate.observe(true);
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_failed_save_is_retried_on_the_next_look_until_it_succeeds_then_never_again() {
        use std::sync::atomic::AtomicUsize;
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = attempts.clone();
        // 1回目・2回目は保存に失敗し、3回目で成功する。
        let gate = FirstSoundGate::new(false, move || counter.fetch_add(1, Ordering::SeqCst) + 1 >= 3);
        gate.observe(true);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        gate.observe(true);
        assert_eq!(attempts.load(Ordering::SeqCst), 2, "失敗したので次の周期で再試行する");
        gate.observe(true);
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        for _ in 0..3 {
            gate.observe(true);
        }
        assert_eq!(attempts.load(Ordering::SeqCst), 3, "成功したあとは書かない");
    }

    #[test]
    fn with_the_real_store_a_save_that_cannot_be_written_is_reported_as_failure() {
        // 保存先が無い設定（書けない）では mark_first_sound_done の結果が失敗になり、ゲートは再試行を続ける。
        use std::sync::atomic::AtomicUsize;
        let store = Arc::new(SettingsStore::open(None, Some(engine())));
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = attempts.clone();
        let gate = FirstSoundGate::new(false, move || {
            counter.fetch_add(1, Ordering::SeqCst);
            !store.mark_first_sound_done().save_failed
        });
        gate.observe(true);
        gate.observe(true);
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    // ---- 見張り1回分（AppState を受ける） ----

    #[test]
    fn one_watch_pass_writes_first_sound_done_only_after_a_sound_really_played() {
        use crate::audio::Mixer;
        use crate::state::AudioInitStatus;
        let dir = TempDir::new();
        let engine = engine();
        let state = AppState::new(AudioInitStatus::Ok { sample_rate: 48_000 }, Some(engine.clone()));
        let store = Arc::new(SettingsStore::open(Some(dir.0.clone()), Some(engine.clone())));
        let gate = gate_writing_to(store, false);

        // 要求を積んだだけ（まだ鳴っていない）では書かない。
        watch_first_sound(&state, &gate);
        engine.play("kick", 0, 1.0);
        watch_first_sound(&state, &gate);
        assert!(!settings_file(&dir).exists(), "音声コールバックが受理する前は書かない");

        // 実際に鳴ったら、次の見張りで書く。
        let mut mixer = Mixer::new(engine.clone());
        let mut buf = vec![0.0_f32; 128];
        mixer.fill_output(&mut buf, 1);
        watch_first_sound(&state, &gate);
        assert!(load(&dir.0).settings.first_sound_done);

        // その後は書かない。
        fs::remove_file(settings_file(&dir)).unwrap();
        watch_first_sound(&state, &gate);
        assert!(!settings_file(&dir).exists());
    }

    // ---- 画面に権限を出さない・自動で登録しない ----

    #[test]
    fn the_screen_capability_lists_only_the_seven_commands_and_event_listening_and_no_plugin_permission() {
        const CAPABILITY: &str = include_str!("../capabilities/default.json");
        let value: serde_json::Value = serde_json::from_str(CAPABILITY).unwrap();
        let mut permissions: Vec<&str> =
            value["permissions"].as_array().unwrap().iter().map(|p| p.as_str().unwrap()).collect();
        permissions.sort();
        assert_eq!(
            permissions,
            [
                "allow-get-settings",
                "allow-get-status",
                "allow-open-input-monitoring-settings",
                "allow-preview-sound",
                "allow-restart-app",
                "allow-set-play-view-open",
                "allow-update-settings",
                "core:event:allow-listen"
            ]
        );
        assert!(!CAPABILITY.contains("allow-emit"), "画面からイベントを送る権限は出さない（受け取りだけ）");
        assert!(!CAPABILITY.contains("autostart"), "ログイン時の起動の権限を画面に出していない");
        assert!(!CAPABILITY.contains("single-instance"));
    }

    #[test]
    fn autostart_is_never_registered_at_startup_only_from_the_menu_handler() {
        const MAIN_RS: &str = include_str!("main.rs");
        const TRAY_RS: &str = include_str!("tray.rs");
        // main.rs（起動の配線）は、登録も解除も呼ばない。
        for call in [".enable()", ".disable()", "autolaunch()"] {
            assert!(!MAIN_RS.contains(call), "main.rs が {call} を呼んでいる");
        }
        // tray.rs でも、登録・解除はメニューの処理（handle_menu_event）より後ろにしか無い。
        let handler = TRAY_RS.find("fn handle_menu_event").expect("メニューの処理がある");
        for call in [".enable()", ".disable()"] {
            let first = TRAY_RS.find(call).expect("メニューから切り替える処理がある");
            assert!(first > handler, "メニュー以外（起動時など）で {call} を呼んでいる");
        }
    }

    // ---- アイコンの状態・窓を出す条件 ----

    #[test]
    fn icon_state_follows_enabled_and_problems_with_problem_first() {
        assert_eq!(icon_state(true, true, true), IconState::On);
        assert_eq!(icon_state(false, true, true), IconState::Off);
        assert_eq!(icon_state(true, false, true), IconState::Problem, "未許可");
        assert_eq!(icon_state(true, true, false), IconState::Problem, "音声デバイス失敗");
        assert_eq!(icon_state(false, false, false), IconState::Problem, "オフでも問題は見せる");
    }

    #[test]
    fn window_is_shown_at_launch_only_in_the_four_agreed_cases() {
        let shown = |first, permission, audio, restarted| !launch_window_reasons(first, permission, audio, restarted).is_empty();
        assert!(!shown(true, true, true, false), "全部そろっていれば窓は出さない");
        assert!(shown(false, true, true, false), "初めて音が鳴るまで");
        assert!(shown(true, false, true, false), "入力監視が未許可");
        assert!(shown(true, true, false, false), "音声デバイスの初期化に失敗");
        assert!(shown(true, true, true, true), "窓のボタンから起動し直したあと");
    }

    #[test]
    fn launch_window_reasons_name_exactly_the_conditions_that_apply() {
        assert!(launch_window_reasons(true, true, true, false).is_empty());
        assert_eq!(launch_window_reasons(false, true, true, false), vec![REASON_FIRST_SOUND_NOT_DONE]);
        assert_eq!(launch_window_reasons(true, false, true, false), vec![REASON_INPUT_PERMISSION_MISSING]);
        assert_eq!(launch_window_reasons(true, true, false, false), vec![REASON_AUDIO_INIT_FAILED]);
        assert_eq!(launch_window_reasons(true, true, true, true), vec![REASON_RESTARTED_FROM_WINDOW]);
        // 複数に当たるときは、すべての名前を出す。
        assert_eq!(
            launch_window_reasons(false, false, false, true),
            vec![
                REASON_FIRST_SOUND_NOT_DONE,
                REASON_INPUT_PERMISSION_MISSING,
                REASON_AUDIO_INIT_FAILED,
                REASON_RESTARTED_FROM_WINDOW,
            ]
        );
    }

    #[test]
    fn restart_mark_shows_the_window_once_even_when_first_sound_is_done() {
        let dir = TempDir::new();
        // 起動し直しの直前に印を残す → 次の起動は、ほかの条件が全部そろっていても窓を出す。
        mark_show_window_next_launch(&dir.0).unwrap();
        assert!(
            decide_window_at_launch(Some(&dir.0), true, true, true),
            "印を見ないと、first_sound_done が真のとき窓が出ない"
        );
        assert!(!dir.0.join(SHOW_WINDOW_MARK_FILE_NAME).exists(), "印は起動時に消す");
        // その次の起動（印なし）は、今までどおり窓を出さない。
        assert!(!decide_window_at_launch(Some(&dir.0), true, true, true), "印がなければ出さない");
    }

    #[test]
    fn restart_mark_is_consumed_even_when_another_condition_already_shows_the_window() {
        let dir = TempDir::new();
        mark_show_window_next_launch(&dir.0).unwrap();
        // 入力監視が未許可で窓が出る起動でも、印は消える（次の起動に持ち越さない）。
        assert!(decide_window_at_launch(Some(&dir.0), true, false, true));
        assert!(!dir.0.join(SHOW_WINDOW_MARK_FILE_NAME).exists());
    }

    #[test]
    fn restart_mark_works_without_a_config_dir_or_mark() {
        assert!(!take_show_window_mark(None), "設定フォルダが分からなければ印なし");
        let dir = TempDir::new();
        assert!(!take_show_window_mark(Some(&dir.0)), "印がなければ偽");
        assert!(!decide_window_at_launch(None, true, true, true), "通常の起動は窓を出さない");
    }

    #[test]
    fn restart_mark_creates_the_config_dir_and_does_not_touch_settings() {
        let dir = TempDir::new();
        let nested = dir.0.join("not-yet");
        mark_show_window_next_launch(&nested).unwrap();
        assert!(nested.join(SHOW_WINDOW_MARK_FILE_NAME).exists());
        assert!(!nested.join("settings.json").exists(), "印は設定ファイルには書かない");
    }

    /// アイコンの (x, y) の画素の不透明度。
    fn icon_alpha(pixels: &[u8], x: u32, y: u32) -> u8 {
        pixels[((y * ICON_SIZE + x) * 4 + 3) as usize]
    }

    #[test]
    fn the_three_icons_are_really_different_pictures() {
        let on = icon_rgba(IconState::On);
        let off = icon_rgba(IconState::Off);
        let problem = icon_rgba(IconState::Problem);
        let expected_len = (ICON_SIZE * ICON_SIZE * 4) as usize;
        assert_eq!(on.len(), expected_len);
        assert_ne!(on, off);
        assert_ne!(on, problem);
        assert_ne!(off, problem);

        // ドラムの胴の真ん中で、塗り・抜き・「！」の違いを見る。
        let c = ICON_SIZE / 2;
        assert_eq!(icon_alpha(&on, c, 19), 255, "オンは胴の中まで塗られている");
        assert_eq!(icon_alpha(&off, c, 19), 0, "オフは輪郭だけで、胴の中が抜けている");
        assert_eq!(icon_alpha(&off, 6, 19), 255, "オフにも胴の側面の線はある");
        assert_eq!(icon_alpha(&problem, c, 12), 0, "問題ありは「！」が抜けている");
        assert_eq!(icon_alpha(&problem, 8, 12), 255, "問題ありの「！」の横は塗られている");
        for pixels in [&on, &off, &problem] {
            assert_eq!(icon_alpha(pixels, 0, 0), 0, "角は透明");
        }
    }

    #[test]
    fn sticks_are_drawn_when_on_or_off_but_not_when_there_is_a_problem() {
        // 左右のスティックの、外側の端の近くと、ドラム側の端の近く。
        let stick_pixels = [(5, 3), (12, 8), (26, 3), (19, 8)];
        for state in [IconState::On, IconState::Off] {
            let pixels = icon_rgba(state);
            for (x, y) in stick_pixels {
                assert_eq!(icon_alpha(&pixels, x, y), 255, "{state:?}: ({x}, {y}) にスティックが無い");
            }
            assert_eq!(icon_alpha(&pixels, 16, 6), 0, "{state:?}: 2本のスティックの間は空いている");
        }

        // 問題ありのドラムは y=5 から始まる。それより上に何か描かれていれば、スティックが残っている。
        let problem = icon_rgba(IconState::Problem);
        for y in 0..5 {
            for x in 0..ICON_SIZE {
                assert_eq!(icon_alpha(&problem, x, y), 0, "問題あり: ({x}, {y}) にスティックが残っている");
            }
        }
    }

    // ---- メニューの文言 ----

    #[test]
    fn menu_language_follows_the_setting_and_the_os_locale_for_auto() {
        assert_eq!(resolve_menu_lang(Language::Ja, Some("en-US")), MenuLang::Ja);
        assert_eq!(resolve_menu_lang(Language::En, Some("ja-JP")), MenuLang::En);
        assert_eq!(resolve_menu_lang(Language::Auto, Some("ja-JP")), MenuLang::Ja);
        assert_eq!(resolve_menu_lang(Language::Auto, Some("JA")), MenuLang::Ja);
        assert_eq!(resolve_menu_lang(Language::Auto, Some("fr-FR")), MenuLang::En);
        assert_eq!(resolve_menu_lang(Language::Auto, None), MenuLang::En);
    }

    #[test]
    fn menu_texts_exist_in_both_languages_and_differ() {
        let ja = menu_text(MenuLang::Ja);
        let en = menu_text(MenuLang::En);
        let pairs = [
            (ja.enabled, en.enabled),
            (ja.open_settings, en.open_settings),
            (ja.open_play, en.open_play),
            (ja.launch_at_login, en.launch_at_login),
            (ja.quit, en.quit),
        ];
        for (j, e) in pairs {
            assert!(!j.is_empty() && !e.is_empty());
            assert_ne!(j, e, "日英で同じ文言になっている: {j}");
        }
    }

    #[test]
    fn tooltips_name_the_state_in_both_languages() {
        for lang in [MenuLang::Ja, MenuLang::En] {
            let text = menu_text(lang);
            let all = [
                text.tooltip(IconState::On),
                text.tooltip(IconState::Off),
                text.tooltip(IconState::Problem),
            ];
            assert_ne!(all[0], all[1]);
            assert_ne!(all[0], all[2]);
            assert_ne!(all[1], all[2]);
        }
        assert_ne!(menu_text(MenuLang::Ja).tooltip(IconState::On), menu_text(MenuLang::En).tooltip(IconState::On));
    }

    #[test]
    fn the_problem_mark_is_wide_enough_to_tell_from_the_on_drum() {
        // 「！」の棒と点の各行で、左右を塗りに挟まれた透明な画素が6px以上続くこと。
        let pixels = icon_rgba(IconState::Problem);
        for row in (8..18).chain(21..25) {
            let c = ICON_SIZE / 2;
            let left = (0..c).rev().take_while(|&x| icon_alpha(&pixels, x, row) == 0).count() as u32;
            let right = (c..ICON_SIZE).take_while(|&x| icon_alpha(&pixels, x, row) == 0).count() as u32;
            assert!(left < c && right < ICON_SIZE - c, "{row} 行目: 「！」の左右が塗られていない");
            assert!(left + right >= 6, "{row} 行目: 「！」の太さが足りない: {}", left + right);
        }
    }
}
