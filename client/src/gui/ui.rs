//! Win32 host manager. State/validation/storage policy live in shared Rust.
pub(super) use super::controls::{draw_button, wide};
use super::{
    controls::{self, BG, FG, FIELD},
    video_window::Window,
};
use crate::{
    app_style::desktop as layout,
    model::{Book, Host},
    presentation as copy,
};
use anyhow::{ensure, Context, Result};
use std::{
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{DataExchange::*, LibraryLoader::*, Memory::*},
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
const ADD: usize = 101;
const REMOVE: usize = 102;
const COPY: usize = 103;
const CONNECT: usize = 104;
const LIST: usize = 105;
const SETTINGS: usize = 106;
const STATUS: i32 = 7;
const NAME: i32 = 120;
const KEY: i32 = 121;
const SAVE: usize = 122;
const BACK: usize = 123;
const TAB: usize = 130;
pub(super) const DISCONNECT: usize = 100;
const COMPLETE: u32 = WM_APP + 2;
pub(super) const VIDEO_READY: u32 = WM_APP + 3;
#[cfg(test)]
type DialogHook = Box<dyn FnOnce(HWND)>;
#[cfg(test)]
thread_local! { static DIALOG_HOOK:std::cell::RefCell<Option<DialogHook>>=const{std::cell::RefCell::new(None)}; }
#[cfg(test)]
thread_local! { static MAIN_HOOK:std::cell::RefCell<Option<DialogHook>>=const{std::cell::RefCell::new(None)}; }
struct Palette {
    body: HFONT,
    heading: HFONT,
    bg: HBRUSH,
    field: HBRUSH,
}
impl Palette {
    unsafe fn new() -> Self {
        Self::sized(layout::BODY, layout::HEADING)
    }
    unsafe fn sized(body: i32, heading: i32) -> Self {
        Self {
            body: controls::font(body, 400),
            heading: controls::font(heading, 700),
            bg: CreateSolidBrush(BG),
            field: CreateSolidBrush(FIELD),
        }
    }
}
impl Drop for Palette {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.body);
            DeleteObject(self.heading);
            DeleteObject(self.bg);
            DeleteObject(self.field);
        }
    }
}

struct Active {
    window: Arc<Window>,
    worker: std::thread::JoinHandle<()>,
    result: Arc<Mutex<Option<Result<()>>>>,
}
struct Form {
    book: Book,
    path: PathBuf,
    identity: PathBuf,
    public: String,
    palette: Palette,
    active: Option<Active>,
    quit_after: bool,
    connection: crate::model::Connection,
}
pub fn show_error(message: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(message).as_ptr(),
            wide("EvoParseq").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
pub fn run() -> Result<()> {
    let options = crate::model::Options::parse(std::env::args_os().skip(1))?;
    let directory =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is unavailable")?)
            .join("EvoParseq");
    run_in(options, directory)
}
fn run_in(options: crate::model::Options, directory: PathBuf) -> Result<()> {
    std::fs::create_dir_all(&directory)?;
    let identity = options
        .identity
        .unwrap_or_else(|| directory.join("client-identity.dpapi"));
    let path = directory.join("evoparseq-hosts.json");
    let public = match std::fs::metadata(&identity) {
        Ok(_) => evoparseq_host::identity::load(&identity)?.public_key(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            evoparseq_host::identity::create(&identity)?
        }
        Err(e) => return Err(e.into()),
    }
    .to_hex();
    let _log_guard = if let Some(log) = options.log {
        ensure!(
            log.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl")),
            "Use a separate .jsonl diagnostic file"
        );
        if let Ok(existing) = std::fs::canonicalize(&log) {
            ensure!(
                existing != std::fs::canonicalize(&identity)?,
                "Diagnostic log must not overwrite the identity"
            );
        }
        crate::event_log::initialize(log, true)?;
        crate::experimental_log::install()?;
        Some(crate::event_log::Guard)
    } else {
        None
    };
    let book = Book::load(&path)?;
    unsafe {
        let class = wide("EvoParseq.Hosts");
        register(&class, Some(proc));
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            wide(crate::model::TITLE).as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            744,
            600,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        ensure!(!hwnd.is_null(), "Cannot create host manager");
        let form = Box::new(Form {
            book,
            path,
            identity,
            public,
            palette: Palette::new(),
            active: None,
            quit_after: false,
            connection: Default::default(),
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(form) as isize);
        build(hwnd);
        refresh(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        #[cfg(test)]
        if let Some(hook) = MAIN_HOOK.with(|value| value.borrow_mut().take()) {
            hook(hwnd);
        }
        let mut message = std::mem::zeroed();
        loop {
            let result = GetMessageW(&mut message, null_mut(), 0, 0);
            if result == 0 {
                break;
            }
            ensure!(result != -1, "Window message processing failed");
            if IsDialogMessageW(hwnd, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    Ok(())
}
unsafe fn register(class: &[u16], proc: WNDPROC) {
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: proc,
        hInstance: GetModuleHandleW(null()),
        hIcon: crate::branding::icon(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: class.as_ptr(),
        ..std::mem::zeroed()
    });
}
unsafe fn form(hwnd: HWND) -> *mut Form {
    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Form
}
unsafe fn label(parent: HWND, font: HFONT, text: &str, rect: [i32; 4]) {
    controls::create(parent, font, "STATIC", text, 0, 0, rect);
}
unsafe fn button(parent: HWND, font: HFONT, text: &str, id: usize, rect: [i32; 4]) -> HWND {
    controls::create(
        parent,
        font,
        "BUTTON",
        text,
        id,
        BS_OWNERDRAW as u32 | WS_TABSTOP,
        rect,
    )
}
unsafe fn build(hwnd: HWND) {
    let f = &*form(hwnd);
    let body = f.palette.body;
    let heading = f.palette.heading;
    let icon = controls::create(
        hwnd,
        body,
        "STATIC",
        "",
        9,
        windows_sys::Win32::System::SystemServices::SS_ICON,
        layout::LOGO,
    );
    SendMessageW(
        icon,
        STM_SETICON,
        crate::branding::launcher_icon() as usize,
        0,
    );
    for (i, text) in crate::app_style::WORDMARK.iter().enumerate() {
        label(hwnd, heading, text, layout::WORDMARK[i]);
    }
    label(hwnd, body, crate::model::SUBTITLE, layout::SUBTITLE);
    button(
        hwnd,
        body,
        layout::SETTINGS_TEXT,
        SETTINGS,
        layout::SETTINGS,
    );
    controls::create(
        hwnd,
        body,
        "LISTBOX",
        "",
        LIST,
        WS_BORDER | WS_VSCROLL | WS_TABSTOP | LBS_NOTIFY as u32,
        layout::HOSTS,
    );
    label(hwnd, body, crate::model::OWN_LABEL, layout::PEER_LABEL);
    let own = controls::create(
        hwnd,
        body,
        "EDIT",
        &f.public,
        8,
        ES_READONLY as u32 | ES_AUTOHSCROLL as u32 | WS_BORDER | WS_TABSTOP,
        layout::PEER,
    );
    SendMessageW(own, EM_SETLIMITTEXT, 64, 0);
    for (i, text) in crate::model::ACTIONS.iter().enumerate() {
        button(
            hwnd,
            body,
            text,
            [ADD, REMOVE, COPY, CONNECT][i],
            copy::HOST_ACTIONS[i],
        );
    }
    controls::create(
        hwnd,
        body,
        "STATIC",
        "Select a host to connect.",
        STATUS as usize,
        0,
        layout::STATUS,
    );
    let menu = CreateMenu();
    for (i, text) in copy::MENU.iter().enumerate() {
        AppendMenuW(
            menu,
            if i == 4 { MF_GRAYED } else { MF_STRING },
            200 + i,
            wide(text).as_ptr(),
        );
    }
    SetMenu(hwnd, menu);
}
unsafe fn status(hwnd: HWND, text: &str) {
    SetWindowTextW(GetDlgItem(hwnd, STATUS), wide(text).as_ptr());
}
unsafe fn refresh(hwnd: HWND) {
    let f = &*form(hwnd);
    let list = GetDlgItem(hwnd, LIST as i32);
    let selected = SendMessageW(list, LB_GETCURSEL, 0, 0);
    SendMessageW(list, LB_RESETCONTENT, 0, 0);
    for host in &f.book.hosts {
        SendMessageW(
            list,
            LB_ADDSTRING,
            0,
            wide(&layout::host_text(&host.name, &host.public_key)).as_ptr() as isize,
        );
    }
    if !f.book.hosts.is_empty() {
        SendMessageW(
            list,
            LB_SETCURSEL,
            selected.max(0).min(f.book.hosts.len() as isize - 1) as usize,
            0,
        );
    }
    let idle = f.active.is_none();
    for id in [ADD, REMOVE, CONNECT, LIST] {
        EnableWindow(GetDlgItem(hwnd, id as i32), i32::from(idle));
    }
}
unsafe fn connect(hwnd: HWND) -> Result<()> {
    let f = &mut *form(hwnd);
    ensure!(
        f.active.is_none() && !f.connection.busy(),
        "A connection is already active"
    );
    let selected = SendMessageW(GetDlgItem(hwnd, LIST as i32), LB_GETCURSEL, 0, 0);
    let host = f
        .book
        .hosts
        .get(selected as usize)
        .context("Select a host first")?;
    let settings = evoparseq_host::config::Settings {
        identity: f.identity.clone(),
        peer: host.public_key.clone(),
        relays: None,
        video: f.book.video,
        route: "automatic".into(),
    };
    settings.validate()?;
    let window = Window::create_native()?;
    window.set_status_target(hwnd);
    let video = window.clone();
    let result = Arc::new(Mutex::new(None));
    let completion = result.clone();
    let target = hwnd as usize;
    let worker = match std::thread::Builder::new()
        .name("evoparseq-session".into())
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::session::run(settings, video.clone())
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("EvoParseq session worker failed")));
            *completion.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
            PostMessageW(target as HWND, COMPLETE, 0, 0);
        }) {
        Ok(worker) => worker,
        Err(error) => {
            window.close();
            return Err(error.into());
        }
    };
    f.active = Some(Active {
        window,
        worker,
        result,
    });
    f.connection.start()?;
    status(hwnd, f.connection.text());
    refresh(hwnd);
    Ok(())
}
unsafe fn command(hwnd: HWND, id: usize) -> Result<()> {
    match id {
        ADD => {
            if let Some(host) = Dialog::add(hwnd)? {
                if IsWindow(hwnd) == 0 {
                    return Ok(());
                }
                let f = &mut *form(hwnd);
                let mut next = f.book.clone();
                next.add(host)?;
                next.save(&f.path)?;
                f.book = next;
                refresh(hwnd);
            }
        }
        REMOVE => {
            let f = &mut *form(hwnd);
            let index = SendMessageW(GetDlgItem(hwnd, LIST as i32), LB_GETCURSEL, 0, 0);
            let mut next = f.book.clone();
            if next.remove(index as usize) {
                next.save(&f.path)?;
                f.book = next;
                refresh(hwnd);
            }
        }
        COPY => clipboard(hwnd, &(*form(hwnd)).public)?,
        CONNECT => connect(hwnd)?,
        SETTINGS | 200 => {
            Dialog::settings(hwnd);
        }
        201 => {
            Dialog::stats(hwnd);
        }
        202 => {
            MessageBoxW(hwnd,wide("Add the host public key here. Add My client key to the host's permitted peer setting. Both identities stay on their own machines.\r\n\r\nF11: Fullscreen\r\nEsc: Exit fullscreen or disconnect").as_ptr(),wide("Help").as_ptr(),MB_OK);
        }
        203 => {
            MessageBoxW(
                hwnd,
                wide(concat!("EvoParseq ", env!("CARGO_PKG_VERSION"))).as_ptr(),
                wide("About EvoParseq").as_ptr(),
                MB_OK,
            );
        }
        _ => {}
    }
    Ok(())
}
unsafe fn clipboard(hwnd: HWND, text: &str) -> Result<()> {
    ensure!(OpenClipboard(hwnd) != 0, "Clipboard is unavailable");
    let result = (|| {
        let text = wide(text);
        let memory = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2);
        ensure!(!memory.is_null(), "Cannot allocate clipboard memory");
        let pointer = GlobalLock(memory) as *mut u16;
        if pointer.is_null() {
            GlobalFree(memory);
            anyhow::bail!("Cannot lock clipboard memory");
        }
        std::ptr::copy_nonoverlapping(text.as_ptr(), pointer, text.len());
        GlobalUnlock(memory);
        if EmptyClipboard() == 0 || SetClipboardData(13, memory).is_null() {
            GlobalFree(memory);
            anyhow::bail!("Cannot copy public key");
        }
        Ok(())
    })();
    CloseClipboard();
    result
}
unsafe fn colors(msg: u32, wp: WPARAM, palette: &Palette) -> LRESULT {
    SetTextColor(wp as HDC, FG);
    SetBkColor(
        wp as HDC,
        if msg == WM_CTLCOLOREDIT || msg == WM_CTLCOLORLISTBOX {
            FIELD
        } else {
            BG
        },
    );
    if msg == WM_CTLCOLOREDIT || msg == WM_CTLCOLORLISTBOX {
        palette.field as isize
    } else {
        palette.bg as isize
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pointer = form(hwnd);
    if !pointer.is_null() {
        match msg {
            WM_COMMAND => {
                if let Err(error) = command(hwnd, wp & 65535) {
                    status(hwnd, &error.to_string());
                }
                return 0;
            }
            VIDEO_READY => {
                let f = &mut *pointer;
                if f.active
                    .as_ref()
                    .is_some_and(|active| active.window.handle() as usize == wp)
                {
                    f.connection.receiving();
                    status(hwnd, f.connection.text());
                }
                return 0;
            }
            COMPLETE => {
                let f = &mut *pointer;
                if let Some(active) = f.active.take() {
                    let _ = active.worker.join();
                    let result = active
                        .result
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                        .unwrap_or_else(|| Err(anyhow::anyhow!("Session ended without a result")));
                    f.connection.finish(result.is_err());
                    status(
                        hwnd,
                        &match result {
                            Ok(()) => "Disconnected".to_string(),
                            Err(error) => error.to_string(),
                        },
                    );
                }
                if f.quit_after {
                    DestroyWindow(hwnd);
                } else {
                    refresh(hwnd);
                }
                return 0;
            }
            WM_CLOSE => {
                let f = &mut *pointer;
                if let Some(active) = &f.active {
                    f.quit_after = true;
                    active.window.request_stop();
                    status(hwnd, "Disconnecting...");
                } else {
                    DestroyWindow(hwnd);
                }
                return 0;
            }
            WM_DRAWITEM if draw_button(lp) => return 1,
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                return colors(msg, wp, &(*pointer).palette)
            }
            WM_ERASEBKGND => {
                let mut rect = std::mem::zeroed();
                GetClientRect(hwnd, &mut rect);
                FillRect(wp as HDC, &rect, (*pointer).palette.bg);
                return 1;
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(pointer));
                PostQuitMessage(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

enum Page {
    Add,
    Settings(usize),
    Stats,
    Session,
}
pub(super) struct Dialog {
    page: Page,
    hwnd: HWND,
    palette: Palette,
    children: Vec<HWND>,
    result: Option<usize>,
    host: Option<Host>,
    done: bool,
    scroll: i32,
}
impl Dialog {
    unsafe fn open(parent: HWND, page: Page, title: &str) -> Self {
        let palette = if matches!(page, Page::Settings(_)) {
            Palette::sized(
                crate::app_style::settings::BODY,
                crate::app_style::settings::HEADING,
            )
        } else {
            Palette::sized(crate::app_style::settings::BODY, layout::HEADING)
        };
        let mut state = Self {
            page,
            hwnd: null_mut(),
            palette,
            children: Vec::new(),
            result: None,
            host: None,
            done: false,
            scroll: 0,
        };
        let class = wide("EvoParseq.Dialog");
        register(&class, Some(dialog_proc));
        let (width, height) = match state.page {
            Page::Settings(_) => (880, 780),
            Page::Session => (440, 1040),
            _ => (740, 560),
        };
        let mut monitor: MONITORINFO = std::mem::zeroed();
        monitor.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let mut placement = [CW_USEDEFAULT, CW_USEDEFAULT, width, height];
        if GetMonitorInfoW(
            MonitorFromWindow(parent, MONITOR_DEFAULTTOPRIMARY),
            &mut monitor,
        ) != 0
        {
            let work = monitor.rcWork;
            placement[2] = width.min(work.right - work.left);
            placement[3] = height.min(work.bottom - work.top);
            let mut owner = work;
            if !parent.is_null() {
                GetWindowRect(parent, &mut owner);
            }
            placement[0] = (owner.left + (owner.right - owner.left - placement[2]) / 2)
                .clamp(work.left, work.right - placement[2]);
            placement[1] = (owner.top + (owner.bottom - owner.top - placement[3]) / 2)
                .clamp(work.top, work.bottom - placement[3]);
        }
        let hwnd = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class.as_ptr(),
            wide(title).as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VSCROLL,
            placement[0],
            placement[1],
            placement[2],
            placement[3],
            parent,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            state.done = true;
            return state;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut state as *mut Self as isize);
        state.build(hwnd);
        state.scroll_to(hwnd, 0);
        EnableWindow(parent, 0);
        ShowWindow(hwnd, SW_SHOW);
        #[cfg(test)]
        if let Some(hook) = DIALOG_HOOK.with(|value| value.borrow_mut().take()) {
            hook(hwnd);
        }
        let mut message = std::mem::zeroed();
        loop {
            if state.done {
                break;
            }
            let result = GetMessageW(&mut message, null_mut(), 0, 0);
            if result <= 0 {
                if result == 0 {
                    PostQuitMessage(message.wParam as i32);
                }
                break;
            }
            if IsDialogMessageW(hwnd, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        // May have received WM_QUIT: retire the userdata before returning stack storage.
        if IsWindow(hwnd) != 0 {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DestroyWindow(hwnd);
        }
        EnableWindow(parent, 1);
        SetForegroundWindow(parent);
        state
    }
    pub(super) unsafe fn add(parent: HWND) -> Result<Option<Host>> {
        Ok(Self::open(parent, Page::Add, copy::ADD_TITLE).host)
    }
    pub(super) unsafe fn settings(parent: HWND) {
        Self::open(parent, Page::Settings(0), copy::SETTINGS_TITLE);
    }
    pub(super) unsafe fn stats(parent: HWND) {
        Self::open(parent, Page::Stats, copy::STATS_TITLE);
    }
    pub(super) unsafe fn session(parent: HWND) -> Option<usize> {
        Self::open(parent, Page::Session, "EvoParseq").result
    }
    unsafe fn create(
        &mut self,
        class: &str,
        text: &str,
        id: usize,
        style: u32,
        mut rect: [i32; 4],
        enabled: bool,
    ) -> HWND {
        if matches!(self.page, Page::Settings(_)) {
            let mut client = std::mem::zeroed();
            GetClientRect(self.hwnd, &mut client);
            rect[0] += (client.right - crate::app_style::settings::TITLE_RECT[2]) / 2;
        }
        let child = controls::create(self.hwnd, self.palette.body, class, text, id, style, rect);
        EnableWindow(child, i32::from(enabled));
        self.children.push(child);
        child
    }
    unsafe fn build(&mut self, hwnd: HWND) {
        self.hwnd = hwnd;
        self.scroll = 0;
        for child in self.children.drain(..) {
            DestroyWindow(child);
        }
        match self.page {
            Page::Add => {
                self.create("STATIC", copy::HOST_NAME, 0, 0, [32, 40, 640, 26], true);
                let name = self.create(
                    "EDIT",
                    "",
                    NAME as usize,
                    WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                    [32, 74, 640, 32],
                    true,
                );
                SendMessageW(name, EM_SETLIMITTEXT, 64, 0);
                self.create(
                    "STATIC",
                    crate::model::HOST_LABEL,
                    0,
                    0,
                    [32, 132, 640, 26],
                    true,
                );
                let key = self.create(
                    "EDIT",
                    "",
                    KEY as usize,
                    WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                    [32, 166, 640, 32],
                    true,
                );
                SendMessageW(key, EM_SETLIMITTEXT, 256, 0);
                self.create(
                    "BUTTON",
                    "Add host",
                    SAVE,
                    BS_OWNERDRAW as u32 | WS_TABSTOP,
                    [490, 240, 182, 40],
                    true,
                );
                self.create("STATIC", "", STATUS as usize, 0, [32, 308, 640, 64], true);
                SetFocus(key);
            }
            Page::Settings(tab) => {
                let heading = self.create(
                    "STATIC",
                    copy::SETTINGS_TITLE,
                    0,
                    0,
                    crate::app_style::settings::TITLE_RECT,
                    true,
                );
                SendMessageW(heading, WM_SETFONT, self.palette.heading as usize, 0);
                for (i, name) in crate::app_style::SETTINGS_TABS.iter().enumerate() {
                    self.create(
                        "BUTTON",
                        name,
                        TAB + i,
                        BS_OWNERDRAW as u32 | WS_TABSTOP,
                        crate::app_style::settings::TABS[i],
                        i != tab,
                    );
                }
                for (i, (label, value)) in copy::tab_rows(tab).into_iter().enumerate() {
                    let y = 242 + i as i32 * 72;
                    self.create(
                        "STATIC",
                        label,
                        0,
                        0,
                        crate::app_style::settings::label(y),
                        true,
                    );
                    self.create(
                        "EDIT",
                        value,
                        0,
                        WS_BORDER | ES_READONLY as u32,
                        crate::app_style::settings::field(y, 32),
                        false,
                    );
                }
                self.create(
                    "BUTTON",
                    "Back",
                    BACK,
                    BS_OWNERDRAW as u32 | WS_TABSTOP,
                    crate::app_style::settings::BACK,
                    true,
                );
                self.create(
                    "BUTTON",
                    "Save",
                    SAVE,
                    BS_OWNERDRAW as u32,
                    crate::app_style::settings::SAVE,
                    false,
                );
            }
            Page::Stats => {
                self.create("STATIC", copy::STATS, 0, 0, [32, 32, 640, 400], true);
            }
            Page::Session => {
                self.create(
                    "STATIC",
                    copy::SESSION_METRICS,
                    0,
                    0,
                    [24, 24, 368, 48],
                    true,
                );
                for (i, label) in crate::app_style::forms::SESSION_LABELS.iter().enumerate() {
                    let y = 88 + i as i32 * 70;
                    self.create("STATIC", label, 0, 0, [24, y, 368, 24], true);
                    self.create(
                        "COMBOBOX",
                        "",
                        0,
                        CBS_DROPDOWNLIST as u32,
                        [24, y + 26, 368, 100],
                        false,
                    );
                }
                for (i, (text, rect)) in crate::app_style::forms::SESSION_ACTIONS.iter().enumerate()
                {
                    self.create(
                        "BUTTON",
                        text,
                        DISCONNECT + i,
                        BS_OWNERDRAW as u32 | WS_TABSTOP,
                        *rect,
                        matches!(i, 0 | 2 | 3),
                    );
                }
            }
        }
    }
    unsafe fn scroll_to(&mut self, hwnd: HWND, requested: i32) {
        let content = match self.page {
            Page::Session => 1000,
            Page::Settings(_) => 720,
            _ => 460,
        };
        let mut rect = std::mem::zeroed();
        GetClientRect(hwnd, &mut rect);
        let next = requested.clamp(0, (content - rect.bottom).max(0));
        let previous = self.scroll;
        self.scroll = next;
        let info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
            nMin: 0,
            nMax: content - 1,
            nPage: rect.bottom.max(0) as u32,
            nPos: next,
            nTrackPos: 0,
        };
        SetScrollInfo(hwnd, SB_VERT, &info, 1);
        if previous != next {
            // Move every child, including controls outside the viewport.
            // SW_SCROLLCHILDREN does not correctly redraw partial children.
            for child in &self.children {
                let mut bounds = std::mem::zeroed();
                GetWindowRect(*child, &mut bounds);
                let mut origin = POINT {
                    x: bounds.left,
                    y: bounds.top,
                };
                MapWindowPoints(null_mut(), hwnd, &mut origin, 1);
                MoveWindow(
                    *child,
                    origin.x,
                    origin.y + previous - next,
                    bounds.right - bounds.left,
                    bounds.bottom - bounds.top,
                    1,
                );
            }
            InvalidateRect(hwnd, null(), 1);
        }
    }
}
unsafe extern "system" fn dialog_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Dialog;
    if !pointer.is_null() {
        match msg {
            WM_SIZE => {
                (*pointer).scroll_to(hwnd, (*pointer).scroll);
                return 0;
            }
            WM_MOUSEWHEEL => {
                let delta = (wp >> 16) as i16 as i32;
                (*pointer).scroll_to(hwnd, (*pointer).scroll - delta / 120 * 48);
                return 0;
            }
            WM_VSCROLL => {
                let current = (*pointer).scroll;
                let requested = match wp as i32 & 65535 {
                    SB_LINEUP => current - 24,
                    SB_LINEDOWN => current + 24,
                    SB_PAGEUP => current - 240,
                    SB_PAGEDOWN => current + 240,
                    SB_TOP => 0,
                    SB_BOTTOM => i32::MAX,
                    SB_THUMBTRACK | SB_THUMBPOSITION => (wp >> 16) as i32,
                    _ => current,
                };
                (*pointer).scroll_to(hwnd, requested);
                return 0;
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                return 0;
            }
            WM_COMMAND => {
                let id = wp & 65535;
                if id == IDCANCEL as usize {
                    DestroyWindow(hwnd);
                    return 0;
                }
                match &(*pointer).page {
                    Page::Add if id == SAVE || id == IDOK as usize => {
                        match Host::new(
                            &controls::text(GetDlgItem(hwnd, NAME), 64),
                            &controls::text(GetDlgItem(hwnd, KEY), 256),
                        ) {
                            Ok(host) => {
                                (*pointer).host = Some(host);
                                DestroyWindow(hwnd);
                            }
                            Err(error) => {
                                SetWindowTextW(
                                    GetDlgItem(hwnd, STATUS),
                                    wide(&error.to_string()).as_ptr(),
                                );
                            }
                        }
                    }
                    Page::Settings(_) if (TAB..TAB + 4).contains(&id) => {
                        (*pointer).page = Page::Settings(id - TAB);
                        (*pointer).build(hwnd);
                    }
                    Page::Session if id == DISCONNECT => Dialog::settings(hwnd),
                    Page::Session if id == DISCONNECT + 2 => {
                        (*pointer).result = Some(DISCONNECT);
                        DestroyWindow(hwnd);
                    }
                    _ if id == BACK || id == DISCONNECT + 3 => {
                        DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                return 0;
            }
            WM_DRAWITEM if draw_button(lp) => return 1,
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => return colors(msg, wp, &(*pointer).palette),
            WM_ERASEBKGND => {
                let mut rect = std::mem::zeroed();
                GetClientRect(hwnd, &mut rect);
                FillRect(wp as HDC, &rect, (*pointer).palette.bg);
                return 1;
            }
            WM_NCDESTROY => {
                (*pointer).done = true;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hook(action: impl FnOnce(HWND) + 'static) {
        DIALOG_HOOK.with(|value| *value.borrow_mut() = Some(Box::new(action)));
    }
    #[test]
    fn standalone_startup_creates_then_reuses_only_an_isolated_local_identity() {
        let directory = std::env::temp_dir().join(format!(
            "evo-startup-{}",
            evoparseq_host::signaling::session_id().unwrap()
        ));
        for _ in 0..2 {
            MAIN_HOOK.with(|value| {
                *value.borrow_mut() = Some(Box::new(|hwnd| unsafe {
                    assert_eq!(controls::text(GetDlgItem(hwnd, 8), 64).len(), 64);
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }))
            });
            run_in(Default::default(), directory.clone()).unwrap();
        }
        let identity = directory.join("client-identity.dpapi");
        let before = std::fs::read(&identity).unwrap();
        assert!(!before.is_empty());
        std::fs::write(&identity, b"invalid-protected-identity").unwrap();
        assert!(run_in(Default::default(), directory.clone()).is_err());
        assert_eq!(
            std::fs::read(&identity).unwrap(),
            b"invalid-protected-identity"
        );
        std::fs::remove_dir_all(directory).unwrap();
    }
    unsafe fn pump() {
        let mut message = std::mem::zeroed();
        while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
            if message.message != WM_QUIT {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    #[test]
    fn native_host_dialog_validates_keys_and_does_not_log_in_or_change_permissions() {
        unsafe {
            let public = nostr::prelude::Keys::generate().public_key().to_hex();
            let expected = public.clone();
            hook(move |hwnd| {
                SendMessageW(hwnd, WM_COMMAND, SAVE, 0);
                assert!(
                    !controls::text(GetDlgItem(hwnd, STATUS), 256).is_empty(),
                    "dialog={} status={} userdata={} last_error={}",
                    IsWindow(hwnd),
                    GetDlgItem(hwnd, STATUS) as usize,
                    GetWindowLongPtrW(hwnd, GWLP_USERDATA),
                    GetLastError()
                );
                SetWindowTextW(GetDlgItem(hwnd, NAME), wide("Desktop").as_ptr());
                SetWindowTextW(GetDlgItem(hwnd, KEY), wide(&public).as_ptr());
                PostMessageW(hwnd, WM_COMMAND, SAVE, 0);
            });
            let host = Dialog::add(null_mut()).unwrap().unwrap();
            assert_eq!(host.public_key, expected);
            assert_eq!(host.name, "Desktop");
            hook(|hwnd| {
                PostMessageW(hwnd, WM_COMMAND, IDCANCEL as usize, 0);
            });
            assert!(Dialog::add(null_mut()).unwrap().is_none());
            pump();
        }
    }
    #[test]
    fn native_settings_session_and_stats_keep_unwired_controls_disabled() {
        unsafe {
            hook(|hwnd| {
                for tab in 0..4 {
                    SendMessageW(hwnd, WM_COMMAND, TAB + tab, 0);
                    let state = &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Dialog);
                    assert!(matches!(state.page,Page::Settings(t) if t==tab));
                    assert_eq!(IsWindowEnabled(GetDlgItem(hwnd, SAVE as i32)), 0);
                }
                SendMessageW(hwnd, WM_VSCROLL, SB_BOTTOM as usize, 0);
                SendMessageW(hwnd, WM_VSCROLL, SB_TOP as usize, 0);
                SendMessageW(hwnd, WM_MOUSEWHEEL, 120usize << 16, 0);
                PostMessageW(hwnd, WM_COMMAND, BACK, 0);
            });
            Dialog::settings(null_mut());
            hook(|hwnd| {
                let state = &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Dialog);
                assert!(state
                    .children
                    .iter()
                    .any(|child| controls::text(*child, 1024).contains("RTT: N/A")));
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            });
            Dialog::stats(null_mut());
            hook(|hwnd| {
                assert_eq!(
                    IsWindowEnabled(GetDlgItem(hwnd, (DISCONNECT + 1) as i32)),
                    0
                );
                assert_ne!(
                    IsWindowEnabled(GetDlgItem(hwnd, (DISCONNECT + 2) as i32)),
                    0
                );
                PostMessageW(hwnd, WM_COMMAND, DISCONNECT + 2, 0);
            });
            assert_eq!(Dialog::session(null_mut()), Some(DISCONNECT));
            pump();
        }
    }
    #[test]
    fn native_host_book_actions_persist_only_public_hosts_and_preserve_keyboard_cancel() {
        unsafe {
            let directory = std::env::temp_dir().join(format!(
                "evo-gui-{}",
                evoparseq_host::signaling::session_id().unwrap()
            ));
            std::fs::create_dir(&directory).unwrap();
            let class = wide("EvoParseq.HostFixture");
            register(&class, Some(proc));
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                wide("fixture").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                744,
                600,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!hwnd.is_null());
            let public = nostr::prelude::Keys::generate().public_key().to_hex();
            let state = Box::new(Form {
                book: Book::default(),
                path: directory.join("hosts.json"),
                identity: directory.join("absent.dpapi"),
                public: public.clone(),
                palette: Palette::new(),
                active: None,
                quit_after: false,
                connection: Default::default(),
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
            build(hwnd);
            refresh(hwnd);
            assert!(connect(hwnd).is_err());
            hook(move |dialog| {
                SetWindowTextW(GetDlgItem(dialog, KEY), wide(&public).as_ptr());
                PostMessageW(dialog, WM_COMMAND, SAVE, 0);
            });
            command(hwnd, ADD).unwrap();
            assert_eq!((*form(hwnd)).book.hosts.len(), 1);
            assert!(!(*form(hwnd)).identity.exists());
            SendMessageW(hwnd, WM_COMMAND, IDCANCEL as usize, 0);
            assert_eq!((*form(hwnd)).book.hosts.len(), 1);
            command(hwnd, REMOVE).unwrap();
            assert!(Book::load(&(*form(hwnd)).path).unwrap().hosts.is_empty());
            command(hwnd, 999).unwrap();
            SendMessageW(hwnd, VIDEO_READY, 0, 0);
            assert_eq!(
                controls::text(GetDlgItem(hwnd, STATUS), 128),
                "Select a host to connect."
            );
            SendMessageW(hwnd, COMPLETE, 0, 0);
            SendMessageW(hwnd, WM_CLOSE, 0, 0);
            pump();
            std::fs::remove_dir_all(directory).unwrap();
        }
    }
}
