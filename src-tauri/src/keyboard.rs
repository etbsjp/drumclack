//! OS全体からのキー入力を「受信専用」で監視する。
//!
//! 採用方式と理由は README の「実装メモ」節を参照。要点だけ書くと:
//!
//! - macOS: `CGEventTap` を **listen-only**（`kCGEventTapOptionListenOnly`）モードで
//!   直接 FFI で張る（[`macos_tap`] モジュール）。これは他アプリへのイベント伝播を
//!   止めない“傍受のみ”のタップで、必要な権限も「アクセシビリティ」ではなく
//!   「入力監視（Input Monitoring）」のみで済む。
//!   `rdev` は使わない。`rdev` はキーイベントごとに `TSMGetInputSourceProperty` 等の
//!   HIToolbox API を内部で呼び、macOS 15 以降ではメインスレッド以外からの呼び出しで
//!   `dispatch_assert_queue_fail` により停止する事例が報告されたため（README参照）。
//!   読むのはキーコード（物理位置）とリピートの印・修飾フラグだけで、文字や入力ソースを
//!   引く API は一切呼ばない。
//! - Windows: 低レベルキーボードフック（`WH_KEYBOARD_LL`）を直接呼ぶ
//!   （[`windows_hook`] モジュール）。読むのは走査コードと拡張キーの印・離しの印だけ
//!   （仮想キーコードは配列・NumLock に依存するので読まない）。マウスのフックは張らず、
//!   イベントも握りつぶさない。
//!
//! キーの位置は音を選ぶことにだけ使い、保存も記録もしない。位置を表す型
//! （[`KeyPosition`]）は表示・ログ出力・保存の機能を持たず、音の名前へ変換する1か所
//! （`assignment::AssignmentTable::sound_for`）の外へ出さない。

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::audio::AudioEngine;
use crate::key_tracker::{KeyEvent, KeyTracker};
use crate::state::AppState;

/// キー入力監視を開始する（プラットフォームごとの実装は下記の各モジュールへ委譲）。
pub fn spawn_listener(engine: Arc<AudioEngine>, state: Arc<AppState>) {
    #[cfg(target_os = "macos")]
    macos_tap::spawn_listener(engine, state);

    #[cfg(target_os = "windows")]
    windows_hook::spawn_listener(engine, state);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (engine, state);
        eprintln!("[drumclack] この OS ではキー入力の監視に対応していません");
    }
}

/// 監視から届いたイベントを状態機械に通し、新しく押されたときだけ発音を試みる。
///
/// キーの位置は、ここで `state.assignments`（割り当ての検索と、オン／オフ・無音の判定）に渡して
/// 音の名前にし、使い切る。演奏用の割り当てで鳴らしたときだけ、音の名前を画面へ知らせる。オフのときや無音のキーのときは、発音を要求しない（強弱の間隔にも数えない）。
/// 強弱の時刻（単調時計）は、打鍵を受け取ったこの時点で取る。
fn dispatch(
    tracker: &mut KeyTracker,
    event: KeyEvent,
    engine: &Arc<AudioEngine>,
    state: &Arc<AppState>,
) {
    dispatch_at(tracker, event, engine, state, Instant::now());
}

/// [`dispatch`] の本体。打鍵の時刻 `hit_at` を外から渡せる（テストで時刻を固定するため）。
fn dispatch_at(
    tracker: &mut KeyTracker,
    event: KeyEvent,
    engine: &Arc<AudioEngine>,
    state: &Arc<AppState>,
    hit_at: Instant,
) {
    // OS からキーのイベントが届いた事実だけを残す（無音のキーでも、どのキーでも同じ）。
    state.note_key_event_received();
    if let Some(position) = tracker.handle(event) {
        if let Some(hit) = state.assignments.hit_for_key(position) {
            // 音量は、遅延テスト用の待ちより前に（打鍵の時点の時刻で）決める。
            let volume = state.assignments.dynamics.next_volume(hit_at);
            handle_key_down(engine.clone(), state.clone(), hit.sound_name, volume);
            // 画面へ送るのは、演奏用の割り当てで鳴らした音の名前だけ（タイピング用の音は送らない）。
            if hit.from_play_set {
                state.assignments.play_mode.notify_played(hit.sound_name);
            }
        }
    }
}

/// キー押下を受けて発音を試みる、プラットフォーム共通の処理。
///
/// `DRUMCLACK_TEST_DELAY_MS` が設定されていれば、その分だけ遅延させてから
/// 発音する（測定用の陽性対照）。呼び出し元のイベントループ／コールバックの
/// スレッドを長時間ブロックしないよう、遅延がある場合は別スレッドへ逃がす。
fn handle_key_down(engine: Arc<AudioEngine>, state: Arc<AppState>, sound_name: &'static str, volume: f32) {
    match state.test_delay_ms {
        Some(ms) => {
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(ms));
                trigger(&engine, sound_name, volume);
            });
        }
        None => trigger(&engine, sound_name, volume),
    }
}

fn trigger(engine: &AudioEngine, sound_name: &str, volume: f32) {
    // 直近の発音時刻は、音声コールバックが実際に鳴らした時点でエンジン側が記録する
    // （16音の上限で鳴らなかった打鍵は記録されない）。
    engine.play_varied(sound_name, volume);
}

/// macOS: `CGEventTap` への直接 FFI によるキー監視。
///
/// ここで使う CoreGraphics / CoreFoundation の API は、タップの配管と、イベントから
/// キーコード・リピートの印・修飾フラグという数値を読むものだけ。文字列や入力ソースを
/// 引く API（`CGEventKeyboardGetUnicodeString`、TIS 系など）は呼ばない。
#[cfg(target_os = "macos")]
mod macos_tap {
    use std::cell::{Cell, RefCell};
    use std::ffi::c_void;
    use std::sync::Arc;

    use super::dispatch;
    use crate::audio::AudioEngine;
    use crate::key_position::KeyPosition;
    use crate::key_tables::{mac_keycode_to_position, mac_modifier_change, ModifierAction};
    use crate::key_tracker::{KeyEvent, KeyTracker};
    use crate::state::AppState;

    // 以降、CoreGraphics/CoreFoundation の型・定数は必要最小限のみを素の FFI で宣言する
    // （`core-graphics` 等の外部クレートは追加せず、`permission.rs` と同じ流儀で
    // フレームワークへ直接リンクする）。

    type CFAllocatorRef = *const c_void;
    type CFMachPortRef = *mut c_void;
    type CFRunLoopSourceRef = *mut c_void;
    type CFRunLoopRef = *mut c_void;
    type CFStringRef = *const c_void;
    type CFIndex = isize;
    type CgEventRef = *mut c_void;
    type CgEventTapProxy = *mut c_void;
    type CgEventTapLocation = u32;
    type CgEventTapPlacement = u32;
    type CgEventTapOptions = u32;
    type CgEventType = u32;
    type CgEventMask = u64;
    type CgEventField = u32;
    type CgEventFlags = u64;

    /// セッション内（現在ログイン中のユーザーセッション）のイベントを対象にする。
    /// `kCGHIDEventTap`（より低レベル）は使わない。
    const K_CG_SESSION_EVENT_TAP: CgEventTapLocation = 1;
    const K_CG_HEAD_INSERT_EVENT_TAP: CgEventTapPlacement = 0;
    /// 傍受のみ（他アプリへのイベント伝播を止めない）。要件どおり。
    const K_CG_EVENT_TAP_OPTION_LISTEN_ONLY: CgEventTapOptions = 1;
    const K_CG_EVENT_KEY_DOWN: CgEventType = 10;
    const K_CG_EVENT_KEY_UP: CgEventType = 11;
    /// 修飾キー（Shift・Cmd 等）の変化は、通常の押下とは別のイベントで届く。
    const K_CG_EVENT_FLAGS_CHANGED: CgEventType = 12;
    /// タイムアウトやユーザー操作でタップが無効化されたことを示す特殊イベント種別。
    const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: CgEventType = 0xFFFF_FFFE;
    const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: CgEventType = 0xFFFF_FFFF;
    /// OS が付けるキーリピートの印（0 以外ならリピート）。
    const K_CG_KEYBOARD_EVENT_AUTOREPEAT: CgEventField = 8;
    /// 物理キーの仮想キーコード（配列・入力ソースに依存しない）。
    const K_CG_KEYBOARD_EVENT_KEYCODE: CgEventField = 9;

    type CgEventTapCallBack = extern "C" fn(
        proxy: CgEventTapProxy,
        event_type: CgEventType,
        event: CgEventRef,
        user_info: *mut c_void,
    ) -> CgEventRef;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGEventTapCreate(
            tap: CgEventTapLocation,
            place: CgEventTapPlacement,
            options: CgEventTapOptions,
            events_of_interest: CgEventMask,
            callback: CgEventTapCallBack,
            user_info: *mut c_void,
        ) -> CFMachPortRef;

        fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
        fn CGEventGetIntegerValueField(event: CgEventRef, field: CgEventField) -> i64;
        fn CGEventGetFlags(event: CgEventRef) -> CgEventFlags;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFMachPortCreateRunLoopSource(
            allocator: CFAllocatorRef,
            port: CFMachPortRef,
            order: CFIndex,
        ) -> CFRunLoopSourceRef;
        fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
        fn CFRunLoopRun();

        static kCFRunLoopCommonModes: CFStringRef;
    }

    /// コールバックへ渡す共有コンテキスト。押下中のキーの集合（`tracker`）は
    /// このスレッドの中だけで使い、外へ出さない。
    /// `tap` はタップ作成後に埋める（無効化通知を受けた際の再有効化に使う）。
    struct TapContext {
        engine: Arc<AudioEngine>,
        state: Arc<AppState>,
        tracker: RefCell<KeyTracker>,
        tap: Cell<CFMachPortRef>,
    }

    /// CGEventTap のコールバック本体。
    ///
    /// イベント種別に応じて、キーコード・リピートの印・修飾フラグだけを読み、
    /// 状態機械へ渡す。listen-only タップでは戻り値は OS 側で無視されるが、
    /// 慣例に従い受け取った `event` をそのまま返す。
    extern "C" fn tap_callback(
        proxy: CgEventTapProxy,
        event_type: CgEventType,
        event: CgEventRef,
        user_info: *mut c_void,
    ) -> CgEventRef {
        // C のコールバックから panic が出ると未定義動作になるため、ここで止める。
        // ここでは何も出力しない（既定の panic フックは文面を stderr に出すが、
        // KeyPosition は Debug/Display を持たないため、キーの位置が文面に載ることはない）。
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tap_callback_body(proxy, event_type, event, user_info)
        }));
        event
    }

    fn tap_callback_body(
        _proxy: CgEventTapProxy,
        event_type: CgEventType,
        event: CgEventRef,
        user_info: *mut c_void,
    ) -> CgEventRef {
        // SAFETY: user_info はこのコールバックを登録する直前に
        // `Box::into_raw` した `TapContext` へのポインタで、
        // 監視スレッドが生きている（= プロセスが動いている）間は有効。
        // コールバックは登録元スレッドのランループ上でのみ呼ばれるため、
        // 単一スレッドからのアクセスに限られる（Cell / RefCell で十分）。
        let ctx = unsafe { &*(user_info as *const TapContext) };

        if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
            || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
        {
            // 止められている間のキーの離しは届かない。押下中の集合を空にしないと、
            // その間に離したキーが「押されたまま」扱いになり、二度と鳴らなくなる。
            ctx.tracker.borrow_mut().handle(KeyEvent::MonitoringInterrupted);
            // 放置すると以降キーを検知できなくなるため、直ちに再有効化する。
            let tap = ctx.tap.get();
            if !tap.is_null() {
                unsafe { CGEventTapEnable(tap, true) };
            }
            return event;
        }

        match event_type {
            K_CG_EVENT_KEY_DOWN | K_CG_EVENT_KEY_UP => {
                let Some(position) = read_position(event) else {
                    return event;
                };
                let key_event = if event_type == K_CG_EVENT_KEY_DOWN {
                    // SAFETY: event はコールバック中のみ有効な有効なイベント。
                    let autorepeat =
                        unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_AUTOREPEAT) } != 0;
                    KeyEvent::Down { position, autorepeat }
                } else {
                    KeyEvent::Up { position }
                };
                dispatch_event(ctx, key_event);
            }
            K_CG_EVENT_FLAGS_CHANGED => {
                // SAFETY: 同上。
                let keycode = unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) };
                let flags = unsafe { CGEventGetFlags(event) };
                let change = u16::try_from(keycode)
                    .ok()
                    .and_then(|keycode| mac_modifier_change(keycode, flags));
                if let Some((position, action)) = change {
                    modifier_events(position, action, |e| dispatch_event(ctx, e));
                }
            }
            _ => {}
        }
        event
    }

    fn read_position(event: CgEventRef) -> Option<KeyPosition> {
        // SAFETY: event はコールバック中のみ有効な有効なイベント。
        let keycode = unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) };
        mac_keycode_to_position(u16::try_from(keycode).ok()?)
    }

    fn dispatch_event(ctx: &TapContext, event: KeyEvent) {
        dispatch(&mut ctx.tracker.borrow_mut(), event, &ctx.engine, &ctx.state);
    }

    /// 修飾キーの変化を、通常キーと同じ押下・離しのイベントへ直す。
    fn modifier_events(position: KeyPosition, action: ModifierAction, mut emit: impl FnMut(KeyEvent)) {
        match action {
            ModifierAction::Down => emit(KeyEvent::Down { position, autorepeat: false }),
            ModifierAction::Up => emit(KeyEvent::Up { position }),
            // CapsLock は離しが届かないので、押して即離した扱いにして集合に残さない。
            ModifierAction::Pressed => {
                emit(KeyEvent::Down { position, autorepeat: false });
                emit(KeyEvent::Up { position });
            }
        }
    }

    pub fn spawn_listener(engine: Arc<AudioEngine>, state: Arc<AppState>) {
        std::thread::spawn(move || {
            let ctx = Box::new(TapContext {
                engine,
                state,
                tracker: RefCell::new(KeyTracker::new()),
                tap: Cell::new(std::ptr::null_mut()),
            });
            let ctx_ptr = Box::into_raw(ctx);

            let event_mask: CgEventMask = (1u64 << K_CG_EVENT_KEY_DOWN)
                | (1u64 << K_CG_EVENT_KEY_UP)
                | (1u64 << K_CG_EVENT_FLAGS_CHANGED);

            // SAFETY: 渡す関数ポインタ・ユーザーデータのポインタはいずれも
            // このスレッドが生きている間有効であり、CFRunLoopRun() が
            // このスレッドを離れない（無限にイベントループを回す）ため、
            // タップ生存中に ctx_ptr が指す先が解放されることは無い。
            let tap = unsafe {
                CGEventTapCreate(
                    K_CG_SESSION_EVENT_TAP,
                    K_CG_HEAD_INSERT_EVENT_TAP,
                    K_CG_EVENT_TAP_OPTION_LISTEN_ONLY,
                    event_mask,
                    tap_callback,
                    ctx_ptr as *mut c_void,
                )
            };

            if tap.is_null() {
                eprintln!(
                    "[drumclack] CGEventTap の作成に失敗しました（入力監視の権限が未許可の可能性があります）"
                );
                // ctx_ptr は誰にも登録されなかったので、ここで責任を持って解放する。
                unsafe {
                    drop(Box::from_raw(ctx_ptr));
                }
                return;
            }

            // SAFETY: ctx_ptr はまだ他スレッドと共有されていない、このスレッド
            // だけが所有するポインタ。コールバックが呼ばれるのは後段の
            // CFRunLoopRun() 開始後（＝このタイミングでの書き込みは安全に先行する）。
            unsafe {
                (*ctx_ptr).tap.set(tap);
            }

            unsafe {
                let source = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
                let run_loop = CFRunLoopGetCurrent();
                CFRunLoopAddSource(run_loop, source, kCFRunLoopCommonModes);
                CGEventTapEnable(tap, true);
                // このスレッドのランループを回し続ける。CGEventTap のコールバックは
                // このランループ上で呼ばれるため、戻ってくることはない
                // （＝以降のコードは実行されない。ctx_ptr はプロセス終了までリークし
                // 続けるが、アプリの生存期間＝プロセス生存期間なので実害は無い）。
                CFRunLoopRun();
            }
        });
    }
}

/// Windows: 低レベルキーボードフック（`WH_KEYBOARD_LL`）の直接呼び出し。
///
/// `rdev` を使わない理由は、打鍵のたびに内部で文字を作ること、マウスのフックも同時に張ること、
/// 取れるキーが配列依存でテンキーの Enter を区別できないこと。ここでは `windows-sys` 等も足さず、
/// macOS 側と同じく必要な API だけを素の FFI で宣言する。
/// フックはキーボードだけで、イベントは常に次のフックへ渡す（握りつぶさない）。
#[cfg(target_os = "windows")]
mod windows_hook {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::sync::Arc;

    use super::dispatch;
    use crate::audio::AudioEngine;
    use crate::key_tables::windows_scancode_to_position;
    use crate::key_tracker::{KeyEvent, KeyTracker};
    use crate::state::AppState;

    const WH_KEYBOARD_LL: i32 = 13;
    const HC_ACTION: i32 = 0;
    /// 拡張キー（テンキー Enter・右 Ctrl・本体の矢印など）の印。
    const LLKHF_EXTENDED: u32 = 0x01;
    /// 離したときに立つ印。
    const LLKHF_UP: u32 = 0x80;

    /// `KBDLLHOOKSTRUCT`。仮想キーコードは配列・NumLock に依存するため読まない
    /// （配置を合わせるためだけに持つ）。
    #[repr(C)]
    struct KbdLlHookStruct {
        _vk_code: u32,
        scan_code: u32,
        flags: u32,
        _time: u32,
        _extra_info: usize,
    }

    #[repr(C)]
    struct Msg {
        hwnd: *mut c_void,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
    }

    type HookProc = unsafe extern "system" fn(code: i32, w_param: usize, l_param: isize) -> isize;

    #[link(name = "user32")]
    extern "system" {
        fn SetWindowsHookExW(
            id_hook: i32,
            proc: HookProc,
            module: *mut c_void,
            thread_id: u32,
        ) -> *mut c_void;
        fn CallNextHookEx(hook: *mut c_void, code: i32, w_param: usize, l_param: isize) -> isize;
        fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, filter_min: u32, filter_max: u32) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(module_name: *const u16) -> *mut c_void;
    }

    struct HookContext {
        engine: Arc<AudioEngine>,
        state: Arc<AppState>,
        tracker: KeyTracker,
    }

    thread_local! {
        // フックのコールバックは、フックを張ったこのスレッドでしか呼ばれない。
        static HOOK_CONTEXT: RefCell<Option<HookContext>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn hook_proc(code: i32, w_param: usize, l_param: isize) -> isize {
        // panic が出ても必ず次のフックへ渡す（キー入力を他のアプリから奪わない）。
        // ここでは何も出力しない（既定の panic フックは文面を stderr に出すが、
        // KeyPosition は Debug/Display を持たないため、キーの位置が文面に載ることはない）。
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handle_hook_event(code, l_param)
        }));
        // イベントは握りつぶさず、必ず次のフックへ渡す。
        unsafe { CallNextHookEx(std::ptr::null_mut(), code, w_param, l_param) }
    }

    fn handle_hook_event(code: i32, l_param: isize) {
        if code == HC_ACTION {
            // SAFETY: HC_ACTION のとき l_param は有効な KBDLLHOOKSTRUCT を指す。
            let info = unsafe { &*(l_param as *const KbdLlHookStruct) };
            let position =
                windows_scancode_to_position(info.scan_code, info.flags & LLKHF_EXTENDED != 0);
            if let Some(position) = position {
                // Windows のフックにはリピートの印が無い。押下中の集合で判定する。
                let key_event = if info.flags & LLKHF_UP != 0 {
                    KeyEvent::Up { position }
                } else {
                    KeyEvent::Down { position, autorepeat: false }
                };
                HOOK_CONTEXT.with(|cell| {
                    if let Some(ctx) = cell.borrow_mut().as_mut() {
                        dispatch(&mut ctx.tracker, key_event, &ctx.engine, &ctx.state);
                    }
                });
            }
        }
    }

    pub fn spawn_listener(engine: Arc<AudioEngine>, state: Arc<AppState>) {
        std::thread::spawn(move || {
            HOOK_CONTEXT.with(|cell| {
                *cell.borrow_mut() = Some(HookContext { engine, state, tracker: KeyTracker::new() });
            });

            // SAFETY: hook_proc はプロセス生存中有効な関数。モジュールハンドルは自プロセスのもの。
            let hook = unsafe {
                SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    hook_proc,
                    GetModuleHandleW(std::ptr::null()),
                    0,
                )
            };
            if hook.is_null() {
                eprintln!("[drumclack] キー入力の監視を開始できませんでした");
                return;
            }

            // 低レベルフックは、フックを張ったスレッドでメッセージを取り出し続けている間だけ呼ばれる。
            // SAFETY: msg は書き込み先として有効な領域。
            let mut msg: Msg = unsafe { std::mem::zeroed() };
            while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {}
        });
    }
}

/// キーの位置から発音の要求まで（状態機械 → 割り当て → 待ち行列）を通して確かめるテスト。
/// OS のフックは通さない（`dispatch` から先は両 OS 共通）。
#[cfg(test)]
mod dispatch_tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    use serde_json::json;

    use std::time::{Duration, Instant};

    use super::{dispatch, dispatch_at};
    use crate::assignment;
    use crate::audio::AudioEngine;
    use crate::drums::build_free_kit;
    use crate::key_position::KeyPosition;
    use crate::key_tracker::{KeyEvent, KeyTracker};
    use crate::settings_store::{SettingsStore, SETTINGS_FILE_NAME};
    use crate::state::{AppState, AudioInitStatus};
    use crate::voices::{PlayRequest, VoicePool};

    const SR: u32 = 48_000;

    struct Rig {
        engine: Arc<AudioEngine>,
        state: Arc<AppState>,
        store: SettingsStore,
        tracker: KeyTracker,
    }

    impl Rig {
        fn new(dir: Option<PathBuf>) -> Self {
            let engine = Arc::new(AudioEngine::new(build_free_kit(SR), SR));
            let state = Arc::new(AppState::new(AudioInitStatus::Ok { sample_rate: SR }, Some(engine.clone())));
            let store = SettingsStore::open_with(dir, Some(engine.clone()), state.assignments.clone());
            Self { engine, state, store, tracker: KeyTracker::new() }
        }

        /// 押して離す。積まれた発音の要求を、鳴らす音の名前の列で返す。
        fn tap(&mut self, position: KeyPosition) -> Vec<&'static str> {
            dispatch(&mut self.tracker, KeyEvent::Down { position, autorepeat: false }, &self.engine, &self.state);
            dispatch(&mut self.tracker, KeyEvent::Up { position }, &self.engine, &self.state);
            self.drain_names()
        }

        fn drain_names(&self) -> Vec<&'static str> {
            let kit = build_free_kit(SR);
            self.engine
                .drain_requests_for_test()
                .into_iter()
                .map(|request| {
                    crate::settings::Sound::ALL
                        .iter()
                        .find(|sound| kit.index_of(sound.name()) == Some(usize::from(request.sound)))
                        .expect("鳴った音はキットの音のどれか")
                        .name()
                })
                .collect()
        }

        fn tap_named(&mut self, name: &str) -> Vec<&'static str> {
            self.tap(KeyPosition::from_code_name(name).expect("キー名"))
        }

        /// 押して離す。積まれた発音の要求を、音の名前に直さずそのまま返す（ボイスに渡して確かめる用）。
        fn tap_requests(&mut self, name: &str) -> Vec<PlayRequest> {
            let position = KeyPosition::from_code_name(name).expect("キー名");
            dispatch(&mut self.tracker, KeyEvent::Down { position, autorepeat: false }, &self.engine, &self.state);
            dispatch(&mut self.tracker, KeyEvent::Up { position }, &self.engine, &self.state);
            self.engine.drain_requests_for_test()
        }
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "drumclack-keyboard-test-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn default_assignment_plays_the_designed_sound_once_per_key() {
        let mut rig = Rig::new(None);
        let cases = [
            ("KeyA", "hat_closed"),
            ("Space", "kick"),
            ("Enter", "snare"),
            ("NumpadEnter", "snare"),
            ("Backspace", "rim"),
            ("Comma", "hat_open"),
            ("Digit2", "tom_high"),
            ("Numpad3", "tom_low"),
            ("Tab", "clap"),
        ];
        for (key, sound) in cases {
            assert_eq!(rig.tap_named(key), [sound], "{key}");
        }
    }

    // 余韻の長いクラッシュを文字キーに割り当てて1秒に10回の速さで5秒打っても、
    // その間に押したスペースのキックが毎回鳴ること（同時発音の16音を使い切らない）。
    // クラッシュの止め合いの組を外すと、2.6秒の余韻が重なって16音が埋まり、途中からキックが鳴らなくなる。
    #[test]
    fn fast_crash_on_letters_never_keeps_the_space_kick_from_sounding() {
        let mut rig = Rig::new(None);
        rig.store.update(&json!({"typing": {"groups": {"letters": "crash"}}})).unwrap();
        let kit = build_free_kit(SR);
        let (crash, kick) = (kit.index_of("crash").unwrap(), kit.index_of("kick").unwrap());
        // 音声の側と同じく、止め合いは5msのフェードで消す。
        let fade = (SR as f32 * 0.005).round() as u32;
        let step_samples = SR as usize / 100;
        let mut pool = VoicePool::new();
        let (mut crashes, mut kicks_requested, mut kicks_started) = (0, 0, 0);

        // 5秒を10ms刻みで進める。文字キーは100msごと、スペースは500msごと（文字キーの50ms後）。
        for step in 0..500 {
            if step % 10 == 0 {
                for request in rig.tap_requests("KeyA") {
                    assert_eq!(usize::from(request.sound), crash, "文字キーでクラッシュが鳴る");
                    pool.start(&kit, request, fade);
                    crashes += 1;
                }
            }
            if step % 50 == 5 {
                for request in rig.tap_requests("Space") {
                    assert_eq!(usize::from(request.sound), kick);
                    kicks_requested += 1;
                    if pool.start(&kit, request, fade) {
                        kicks_started += 1;
                    }
                }
            }
            for _ in 0..step_samples {
                pool.mix_next_sample(&kit);
            }
        }

        assert_eq!(crashes, 50, "1秒に10回×5秒");
        assert_eq!(kicks_requested, 10);
        assert_eq!(kicks_started, kicks_requested, "鳴らなかったキックがある");
    }

    #[test]
    fn silent_keys_request_no_sound() {
        let mut rig = Rig::new(None);
        for key in ["ArrowUp", "ArrowLeft", "PageDown", "ShiftLeft", "MetaLeft", "CapsLock", "Lang1", "KanaMode"] {
            assert_eq!(rig.tap_named(key).len(), 0, "{key}");
        }
        // 利用者が「無音」にしたキー。同じグループの別のキーは鳴る。
        rig.store.update(&json!({"typing": {"keys": {"KeyA": "none"}}})).unwrap();
        assert_eq!(rig.tap_named("KeyA").len(), 0);
        assert_eq!(rig.tap_named("KeyB"), ["hat_closed"]);
        // 無音のグループを鳴る音に変えれば、そのグループのキーが鳴る。
        rig.store.update(&json!({"typing": {"groups": {"navigation": "tom_low"}}})).unwrap();
        assert_eq!(rig.tap_named("ArrowUp"), ["tom_low"]);
    }

    #[test]
    fn any_key_event_marks_that_monitoring_receives_events_even_if_silent_or_off() {
        let mut rig = Rig::new(None);
        assert!(!rig.state.key_events_seen(), "打鍵の前は届いていない");
        assert!(!crate::state::build_snapshot(&rig.state).key_events_seen);

        // 無音のキーでも、オフの間でも、「届いた」事実は残る（鳴るかどうかとは別）。
        rig.store.set_enabled(false);
        assert_eq!(rig.tap_named("ArrowUp").len(), 0);
        assert!(rig.state.key_events_seen());
        assert!(crate::state::build_snapshot(&rig.state).key_events_seen);
    }

    #[test]
    fn while_disabled_no_key_requests_a_sound_but_monitoring_goes_on() {
        let mut rig = Rig::new(None);
        assert_eq!(rig.tap_named("KeyA").len(), 1, "オンなら鳴る（前提）");

        rig.store.set_enabled(false);

        for &position in KeyPosition::ALL {
            assert_eq!(rig.tap(position).len(), 0);
        }
        // オフの間に押しっぱなしにしたキーは、オンに戻した後も押下中として扱われる（監視は続いている）。
        let a = KeyPosition::from_code_name("KeyA").unwrap();
        dispatch(&mut rig.tracker, KeyEvent::Down { position: a, autorepeat: false }, &rig.engine, &rig.state);
        rig.store.set_enabled(true);
        dispatch(&mut rig.tracker, KeyEvent::Down { position: a, autorepeat: false }, &rig.engine, &rig.state);
        assert_eq!(rig.drain_names().len(), 0);
        dispatch(&mut rig.tracker, KeyEvent::Up { position: a }, &rig.engine, &rig.state);
        assert_eq!(rig.tap(a).len(), 1, "オンに戻せば鳴る");
    }

    #[test]
    fn preview_sounds_even_while_disabled() {
        let rig = Rig::new(None);
        rig.store.set_enabled(false);

        assignment::preview(&rig.engine, "clap").unwrap();

        assert_eq!(rig.drain_names(), ["clap"]);
    }

    #[test]
    fn rewriting_the_settings_file_and_then_updating_through_the_command_changes_what_plays() {
        let dir = TempDir::new();
        // 起動前に設定ファイルを書き換えておく（文字キー全体をスネア、KeyJ だけキック）。
        std::fs::write(
            dir.0.join(SETTINGS_FILE_NAME),
            r#"{"typing": {"groups": {"letters": "snare"}, "keys": {"KeyJ": "kick"}}}"#,
        )
        .unwrap();
        let mut rig = Rig::new(Some(dir.0.clone()));
        assert_eq!(rig.tap_named("KeyA"), ["snare"], "ファイルの内容が起動時から効く");
        assert_eq!(rig.tap_named("KeyJ"), ["kick"]);

        // 起動し直さずに、命令経由の更新で鳴り方が変わる。
        rig.store.update(&json!({"typing": {"keys": {"KeyA": "tom_low"}, "groups": {"letters": "rim"}}})).unwrap();
        assert_eq!(rig.tap_named("KeyA"), ["tom_low"]);
        assert_eq!(rig.tap_named("KeyB"), ["rim"]);
        assert_eq!(rig.tap_named("KeyJ"), ["kick"], "送られなかったキーの上書きはそのまま");

        // null で上書きを消すと、グループに従う。さらにグループも消すと既定に戻る。
        rig.store.update(&json!({"typing": {"keys": {"KeyA": null}}})).unwrap();
        assert_eq!(rig.tap_named("KeyA"), ["rim"]);
        rig.store.update(&json!({"typing": {"groups": {"letters": null}}})).unwrap();
        assert_eq!(rig.tap_named("KeyA"), ["hat_closed"]);
    }

    #[test]
    fn held_key_still_plays_only_once_through_the_assignment() {
        let mut rig = Rig::new(None);
        let space = KeyPosition::from_code_name("Space").unwrap();
        let mut requests = 0;
        for repeat in [false, true, true, true] {
            dispatch(&mut rig.tracker, KeyEvent::Down { position: space, autorepeat: repeat }, &rig.engine, &rig.state);
            requests += rig.drain_names().len();
        }
        assert_eq!(requests, 1);
    }

    /// 打鍵（押して離す）を時刻 `hit_at` で通し、積まれた発音の音量を返す。
    fn tap_at(rig: &mut Rig, name: &str, hit_at: Instant) -> Vec<f32> {
        let position = KeyPosition::from_code_name(name).expect("キー名");
        dispatch_at(&mut rig.tracker, KeyEvent::Down { position, autorepeat: false }, &rig.engine, &rig.state, hit_at);
        dispatch_at(&mut rig.tracker, KeyEvent::Up { position }, &rig.engine, &rig.state, hit_at);
        rig.engine.drain_requests_for_test().into_iter().map(|request| request.volume).collect()
    }

    #[test]
    fn silent_keys_in_between_do_not_change_the_interval_calculation() {
        // 同じ時刻の列（A を 0ms・300ms・400ms に打つ）を、無音のキーを挟む／挟まないで通す。
        let run = |with_silent_keys: bool| {
            let mut rig = Rig::new(None);
            rig.store.update(&json!({"dynamics": 1.0})).unwrap();
            let start = Instant::now();
            let mut volumes = Vec::new();
            for t in [0u64, 300, 400] {
                if with_silent_keys && t > 0 {
                    // 直前の打鍵から 10ms 後に、無音のキー（Shift・矢印・Cmd）を打つ。
                    for key in ["ShiftLeft", "ArrowUp", "MetaLeft"] {
                        let silent = tap_at(&mut rig, key, start + Duration::from_millis(t - 10));
                        assert!(silent.is_empty(), "{key} は鳴らないはず");
                    }
                }
                volumes.extend(tap_at(&mut rig, "KeyA", start + Duration::from_millis(t)));
            }
            volumes
        };
        let without = run(false);
        assert_eq!(without.len(), 3);
        assert_eq!(without, run(true), "無音のキーを挟んだら音量が変わった");
        // 前提: 間隔 100ms の打鍵は、間隔 300ms の打鍵より小さい（間隔が音量に効いている）。
        assert!(without[2] < without[1], "{without:?}");
    }

    #[test]
    fn dynamics_setting_changes_the_requested_volume_through_the_settings_command() {
        let mut rig = Rig::new(None);
        let start = Instant::now();
        // 既定の幅（0.6）。連打（30ms）は、最初の1打より小さい。
        let first = tap_at(&mut rig, "KeyA", start)[0];
        let rapid = tap_at(&mut rig, "KeyA", start + Duration::from_millis(30))[0];
        assert!(rapid < first * 0.8, "既定の幅で連打が小さくならない: {first} {rapid}");

        // 幅 0 にすると、揺らぎも含めて常に同じ（1.0）。
        rig.store.update(&json!({"dynamics": 0.0})).unwrap();
        let volumes: Vec<f32> = [10u64, 20, 30, 500, 510]
            .iter()
            .flat_map(|t| tap_at(&mut rig, "KeyA", start + Duration::from_millis(1000 + t)))
            .collect();
        assert_eq!(volumes.len(), 5);
        assert!(volumes.iter().all(|v| *v == 1.0), "{volumes:?}");
    }

    #[test]
    fn volume_is_decided_when_the_key_is_hit_not_after_the_test_delay() {
        // 遅延テスト用の経路（別スレッドで待ってから鳴らす）。
        let engine = Arc::new(AudioEngine::new(build_free_kit(SR), SR));
        let mut state = AppState::new(AudioInitStatus::Ok { sample_rate: SR }, Some(engine.clone()));
        state.test_delay_ms = Some(100);
        let state = Arc::new(state);
        let store = SettingsStore::open_with(None, Some(engine.clone()), state.assignments.clone());
        store.update(&json!({"dynamics": 1.0})).unwrap();
        let mut tracker = KeyTracker::new();

        let start = Instant::now();
        // 実際には続けて呼ぶが、打鍵の時刻は 500ms 離れていたことにする。
        for (key, offset_ms) in [("KeyA", 0u64), ("KeyB", 500)] {
            let position = KeyPosition::from_code_name(key).unwrap();
            let hit_at = start + Duration::from_millis(offset_ms);
            dispatch_at(&mut tracker, KeyEvent::Down { position, autorepeat: false }, &engine, &state, hit_at);
        }

        // 待っている間は鳴らない。鳴ったときの音量は、待った後の時計ではなく打鍵の時刻（500ms 差＝最大側）で決まっている。
        // 待った後の時計で測ると、2打目は直前の打鍵からほぼ 0ms になり、最小側（0.3 前後）になってしまう。
        assert!(engine.drain_requests_for_test().is_empty(), "遅延の間に鳴った");
        std::thread::sleep(Duration::from_millis(500));
        let volumes: Vec<f32> = engine.drain_requests_for_test().into_iter().map(|r| r.volume).collect();
        assert_eq!(volumes.len(), 2);
        assert!(volumes.iter().all(|v| *v > 0.75), "打鍵の時刻でなく待った後の時計で測っている: {volumes:?}");
    }

    // ---- 演奏モード（演奏用の割り当てと、画面への「鳴った音の名前」の知らせ） ----

    /// 知らせを溜める出口を付けた組み立て。
    fn rig_with_recorder() -> (Rig, Arc<crate::play_mode::test_support::Recorder>) {
        let rig = Rig::new(None);
        let recorder = Arc::new(crate::play_mode::test_support::Recorder::default());
        rig.state.assignments.play_mode.set_events(recorder.clone());
        (rig, recorder)
    }

    /// このテストが使う演奏用の配置（既定の配置とは別。既定の配置を決め直しても、このテストは変わらない）。
    const TEST_LAYOUT: [(&str, &str); 9] = [
        ("KeyA", "kick"),
        ("KeyS", "snare"),
        ("KeyD", "rim"),
        ("KeyF", "clap"),
        ("KeyJ", "hat_closed"),
        ("KeyK", "hat_open"),
        ("KeyL", "tom_high"),
        ("Semicolon", "tom_low"),
        ("Space", "kick"),
    ];

    /// 演奏用の配置を [`TEST_LAYOUT`] にそろえる。
    fn apply_test_layout(rig: &Rig) {
        let keys: serde_json::Map<String, serde_json::Value> =
            TEST_LAYOUT.iter().map(|(key, sound)| (key.to_string(), json!(sound))).collect();
        rig.store.update(&json!({"play": {"keys": keys}})).unwrap();
    }

    /// 演奏用の配置をそろえたうえで、演奏の画面が開いていて窓が最前面の状態にする。
    fn start_playing(rig: &Rig) {
        apply_test_layout(rig);
        rig.state.assignments.play_mode.set_view_open(true);
        rig.state.assignments.play_mode.set_window_focused(true);
    }

    /// 割り当てのあるキーも無いキーも含めて、全キーを1回ずつ打つ。
    fn tap_every_key(rig: &mut Rig) {
        for &position in KeyPosition::ALL {
            rig.tap(position);
        }
    }

    #[test]
    fn nothing_is_sent_to_the_screen_unless_the_play_view_is_open_and_frontmost() {
        // 演奏の画面が閉じている／窓が最前面でない／どちらでもない、の3通りで、全キーを打っても知らせは0件。
        for (view_open, focused) in [(false, true), (true, false), (false, false)] {
            let (mut rig, recorder) = rig_with_recorder();
            // 演奏用の割り当てで鳴らせば知らせが出る状況で、遮断が効いていることを確かめる。
            apply_test_layout(&rig);
            rig.state.assignments.play_mode.set_view_open(view_open);
            rig.state.assignments.play_mode.set_window_focused(focused);

            tap_every_key(&mut rig);

            assert_eq!(recorder.sounds().len(), 0, "画面 {view_open}・最前面 {focused}");
        }
    }

    #[test]
    fn play_assignments_sound_and_notify_only_the_sound_name_while_playing() {
        let (mut rig, recorder) = rig_with_recorder();
        start_playing(&rig);

        // 演奏用の配置で鳴り、同じ名前が知らされる。
        let cases = TEST_LAYOUT;
        for (key, sound) in cases {
            assert_eq!(rig.tap_named(key), [sound], "{key} の発音");
        }
        // 無音のキーは鳴らさず、知らせもしない。
        assert_eq!(rig.tap_named("KeyG").len(), 0);
        assert_eq!(rig.tap_named("Enter").len(), 0);

        // 知らせは、鳴った音の名前だけ（キーの名前・時刻は含まない）。順番も鳴らした順。
        let expected: Vec<String> = cases.iter().map(|(_, sound)| sound.to_string()).collect();
        assert_eq!(recorder.sounds(), expected);
        let sound_names: Vec<&str> = crate::settings::Sound::ALL.iter().map(|sound| sound.name()).collect();
        assert!(recorder.sounds().iter().all(|sent| sound_names.contains(&sent.as_str())));
    }

    #[test]
    fn switching_to_another_app_goes_back_to_typing_assignments_and_stops_notifying() {
        let (mut rig, recorder) = rig_with_recorder();
        start_playing(&rig);
        assert_eq!(rig.tap_named("KeyA"), ["kick"]);
        assert_eq!(recorder.sounds(), ["kick"]);

        // 別のアプリに切り替える（窓が最前面でなくなる）。
        rig.state.assignments.play_mode.set_window_focused(false);
        assert_eq!(rig.tap_named("KeyA"), ["hat_closed"], "タイピング用に戻る");
        assert_eq!(recorder.sounds(), ["kick"], "戻った後の音は知らせない");

        // 戻ってくると、また演奏用。
        rig.state.assignments.play_mode.set_window_focused(true);
        assert_eq!(rig.tap_named("KeyA"), ["kick"]);
        assert_eq!(recorder.sounds(), ["kick", "kick"]);

        // 区画を移ってもタイピング用に戻る。
        rig.state.assignments.play_mode.set_view_open(false);
        assert_eq!(rig.tap_named("KeyA"), ["hat_closed"]);
        assert_eq!(recorder.sounds().len(), 2);
    }

    #[test]
    fn play_assignments_follow_the_play_overrides_and_the_off_switch() {
        let (mut rig, recorder) = rig_with_recorder();
        start_playing(&rig);
        rig.store.update(&json!({"play": {"keys": {"KeyG": "tom_low"}}, "typing": {"keys": {"KeyA": "clap"}}})).unwrap();
        assert_eq!(rig.tap_named("KeyG"), ["tom_low"], "演奏用の上書きが効く");
        assert_eq!(rig.tap_named("KeyA"), ["kick"], "タイピング用の上書きは演奏用には効かない");

        // オフの間は、鳴らさず知らせもしない（監視は続く）。
        rig.store.set_enabled(false);
        tap_every_key(&mut rig);
        assert_eq!(recorder.sounds(), ["tom_low", "kick"]);
    }

    // ---- 演奏用の既定の配置（実機で叩いて決める。決め直すときは、この表と assignment.rs・web/key-data.json を同じ変更で揃える） ----

    #[test]
    fn play_default_layout_is_the_home_row_eight_sounds_and_space_and_everything_else_is_silent() {
        let (mut rig, recorder) = rig_with_recorder();
        rig.state.assignments.play_mode.set_view_open(true);
        rig.state.assignments.play_mode.set_window_focused(true);

        let layout = [
            ("KeyA", "kick"),
            ("KeyS", "snare"),
            ("KeyD", "rim"),
            ("KeyF", "clap"),
            ("KeyJ", "hat_closed"),
            ("KeyK", "hat_open"),
            ("KeyL", "tom_high"),
            ("Semicolon", "tom_low"),
            ("Space", "kick"),
        ];
        // 8音がそろっている（叩き分けられる）こと。
        let mut sounds: Vec<&str> = layout.iter().map(|(_, sound)| *sound).collect();
        sounds.sort_unstable();
        sounds.dedup();
        assert_eq!(sounds.len(), 8);

        for &position in KeyPosition::ALL {
            let name = crate::key_position::KeyPosition::code_name(position);
            let expected: Vec<&str> =
                layout.iter().filter(|(key, _)| *key == name).map(|(_, sound)| *sound).collect();
            assert_eq!(rig.tap(position), expected, "{name}");
        }
        assert_eq!(recorder.sounds().len(), layout.len(), "鳴った音だけが知らされる");
    }
}
