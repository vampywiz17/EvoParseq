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
const ROUTE: usize = 150;
const CF_ENABLED: usize = 151;
const CF_KEY: usize = 152;
const CF_TOKEN: usize = 153;
const CF_TTL: usize = 154;
const CF_CACHE: usize = 155;
const CF_FORGET: usize = 156;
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
    turn: crate::network::Service,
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
            turn: Default::default(),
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
    for id in [ADD, REMOVE, CONNECT, LIST, SETTINGS] {
        EnableWindow(GetDlgItem(hwnd, id as i32), i32::from(idle));
    }
    EnableMenuItem(
        GetMenu(hwnd),
        200,
        MF_BYCOMMAND | if idle { MF_ENABLED } else { MF_GRAYED },
    );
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
        slice_rows: 0,
        permissions: Default::default(),
        identity: f.identity.clone(),
        peer: host.public_key.clone(),
        relays: None,
        video: f.book.video,
        route: f.book.network.route.mode().into(),
    };
    settings.validate()?;
    f.book.network.validate()?;
    let network = f.book.network.clone();
    let turn = f.turn.clone();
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
                crate::session::run(settings, network, turn, video.clone())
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
            let f = &mut *form(hwnd);
            if f.active.is_none() {
                if let Some(network) = Dialog::settings(hwnd, &f.book.network) {
                    let mut next = f.book.clone();
                    next.network = network;
                    next.save(&f.path)?;
                    if next.network.invalidates_cache(&f.book.network) {
                        f.turn.clear();
                    }
                    f.book = next;
                }
            }
        }
        201 => {
            Dialog::stats(
                hwnd,
                (*form(hwnd)).active.as_ref().map(|a| a.window.clone()),
            );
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
    live: Option<Arc<Window>>,
    hwnd: HWND,
    palette: Palette,
    children: Vec<HWND>,
    result: Option<usize>,
    host: Option<Host>,
    done: bool,
    scroll: i32,
    network: crate::network::Settings,
    draft: crate::network::Draft,
    saved_network: Option<crate::network::Settings>,
}
impl Dialog {
    unsafe fn open(parent: HWND, page: Page, title: &str) -> Self {
        Self::open_with_network(parent, page, title, Default::default(), None)
    }
    unsafe fn open_with_network(
        parent: HWND,
        page: Page,
        title: &str,
        network: crate::network::Settings,
        live: Option<Arc<Window>>,
    ) -> Self {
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
            live,
            hwnd: null_mut(),
            palette,
            children: Vec::new(),
            result: None,
            host: None,
            done: false,
            scroll: 0,
            draft: crate::network::Draft::new(&network),
            network,
            saved_network: None,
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
    pub(super) unsafe fn settings(
        parent: HWND,
        network: &crate::network::Settings,
    ) -> Option<crate::network::Settings> {
        Self::open_with_network(
            parent,
            Page::Settings(0),
            copy::SETTINGS_TITLE,
            network.clone(),
            None,
        )
        .saved_network
    }
    pub(super) unsafe fn stats(parent: HWND, live: Option<Arc<Window>>) {
        Self::open_with_network(
            parent,
            Page::Stats,
            copy::STATS_TITLE,
            Default::default(),
            live,
        );
    }
    pub(super) unsafe fn session(parent: HWND, live: Option<Arc<Window>>) -> Option<usize> {
        Self::open_with_network(parent, Page::Session, "EvoParseq", Default::default(), live).result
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
                if tab == 0 {
                    self.build_network();
                } else {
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
                    BS_OWNERDRAW as u32 | WS_TABSTOP,
                    crate::app_style::settings::SAVE,
                    tab == 0,
                );
            }
            Page::Stats => {
                self.create("STATIC", copy::STATS, 450, 0, [32, 32, 640, 400], true);
                if self.live.is_some() {
                    self.telemetry();
                    SetTimer(hwnd, 1, 500, None);
                }
            }
            Page::Session => {
                self.create(
                    "STATIC",
                    copy::SESSION_METRICS,
                    451,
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
                self.create(
                    "STATIC",
                    "Host telemetry N/A",
                    450,
                    0,
                    [24, 714, 378, 116],
                    true,
                );
                for (i, (name, choices)) in copy::DEVICES.iter().enumerate() {
                    let y = 510 + i as i32 * 66;
                    self.create("STATIC", name, 0, 0, [24, y, 368, 22], true);
                    let combo = self.create(
                        "COMBOBOX",
                        "",
                        440 + i,
                        CBS_DROPDOWNLIST as u32 | WS_TABSTOP,
                        [24, y + 23, 368, 140],
                        false,
                    );
                    for (index, choice) in choices.iter().enumerate() {
                        if i == 0
                            && copy::input_mode(index) == Some(evoparseq_host::control::ABSOLUTE)
                            && !self.live.as_ref().is_some_and(|w| {
                                w.panel.absolute.load(std::sync::atomic::Ordering::Relaxed)
                            })
                        {
                            continue;
                        }
                        let item =
                            SendMessageW(combo, CB_ADDSTRING, 0, wide(choice).as_ptr() as isize);
                        if i == 0 && item >= 0 {
                            SendMessageW(
                                combo,
                                CB_SETITEMDATA,
                                item as usize,
                                copy::input_mode(index).unwrap() as isize,
                            );
                        }
                    }
                    let selected = self.live.as_ref().map_or(0, |w| {
                        let state = w.panel.state();
                        [state.input, u8::from(state.audio), state.display][i]
                    });
                    if i == 0 {
                        for n in 0..SendMessageW(combo, CB_GETCOUNT, 0, 0) {
                            if SendMessageW(combo, CB_GETITEMDATA, n as usize, 0)
                                == selected as isize
                            {
                                SendMessageW(combo, CB_SETCURSEL, n as usize, 0);
                            }
                        }
                    } else {
                        SendMessageW(combo, CB_SETCURSEL, selected as usize, 0);
                    }
                }
                if self.live.is_some() {
                    self.telemetry();
                    SetTimer(hwnd, 1, 500, None);
                }
                for (i, (text, rect)) in crate::app_style::forms::SESSION_ACTIONS.iter().enumerate()
                {
                    self.create(
                        "BUTTON",
                        text,
                        DISCONNECT + i,
                        BS_OWNERDRAW as u32 | WS_TABSTOP,
                        *rect,
                        matches!(i, 2 | 3),
                    );
                }
            }
        }
    }
    unsafe fn telemetry(&self) {
        let Some(window) = &self.live else {
            return;
        };
        let report = window.panel.stats.lock().unwrap().clone();
        if matches!(self.page, Page::Stats) {
            let text = copy::connection_stats(
                &window.panel,
                report.as_ref(),
                &window.local.lock().unwrap(),
            );
            SetWindowTextW(GetDlgItem(self.hwnd, 450), wide(&text).as_ptr());
            return;
        }
        if let Some(stats) = report {
            SetWindowTextW(
                GetDlgItem(self.hwnd, 450),
                wide(&copy::host_metrics(&stats)).as_ptr(),
            );
            for (i, enabled) in stats.permissions.iter().enumerate() {
                EnableWindow(GetDlgItem(self.hwnd, 440 + i as i32), i32::from(*enabled));
            }
        }
        let local = window.local.lock().unwrap().clone();
        if !local.is_empty() {
            SetWindowTextW(GetDlgItem(self.hwnd, 451), wide(&local).as_ptr());
        }
    }
    unsafe fn build_network(&mut self) {
        use crate::app_style::settings as s;
        use crate::network as n;
        self.create(
            "STATIC",
            n::PROTOCOL_LABEL,
            0,
            0,
            s::label(n::ROW_Y[0]),
            true,
        );
        self.create(
            "EDIT",
            n::PROTOCOL_NAME,
            0,
            WS_BORDER | ES_READONLY as u32,
            s::field(n::ROW_Y[0], 32),
            false,
        );
        self.create(
            "STATIC",
            crate::app_style::forms::CONNECTION_ROUTE.label,
            0,
            0,
            s::label(n::ROW_Y[1]),
            true,
        );
        let route = self.create(
            "COMBOBOX",
            "",
            ROUTE,
            CBS_DROPDOWNLIST as u32 | WS_VSCROLL | WS_TABSTOP,
            s::field(n::ROW_Y[1], 200),
            true,
        );
        for label in n::Route::LABELS {
            SendMessageW(route, CB_ADDSTRING, 0, wide(label).as_ptr() as isize);
        }
        SendMessageW(route, CB_SETCURSEL, self.draft.route.index(), 0);
        for (id, label, y, checked) in [
            (CF_ENABLED, n::ENABLE_LABEL, n::ROW_Y[2], self.draft.enabled),
            (CF_CACHE, n::CACHE_LABEL, n::ROW_Y[6], self.draft.cache),
            (CF_FORGET, n::FORGET_LABEL, n::ROW_Y[7], self.draft.forget),
        ] {
            let control = self.create(
                "BUTTON",
                label,
                id,
                BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
                [0, y, 820, 32],
                true,
            );
            SendMessageW(control, BM_SETCHECK, usize::from(checked), 0);
        }
        for (id, label, y, value, limit, password) in [
            (
                CF_KEY,
                n::KEY_LABEL,
                n::ROW_Y[3],
                self.draft.key_id.clone(),
                256,
                false,
            ),
            (
                CF_TOKEN,
                n::TOKEN_LABEL,
                n::ROW_Y[4],
                String::new(),
                4096,
                true,
            ),
            (
                CF_TTL,
                n::TTL_LABEL,
                n::ROW_Y[5],
                self.draft.ttl.clone(),
                10,
                false,
            ),
        ] {
            self.create("STATIC", label, 0, 0, s::label(y), true);
            let field = self.create(
                "EDIT",
                &value,
                id,
                WS_BORDER
                    | WS_TABSTOP
                    | ES_AUTOHSCROLL as u32
                    | if password { ES_PASSWORD as u32 } else { 0 },
                s::field(y, 32),
                true,
            );
            SendMessageW(field, EM_SETLIMITTEXT, limit, 0);
            if password {
                SetWindowTextW(field, wide(&self.draft.token).as_ptr());
            }
        }
        self.create(
            "STATIC",
            n::TOKEN_HELP,
            0,
            0,
            s::help(n::ROW_Y[4], 64),
            true,
        );
        self.create("STATIC", "", STATUS as usize, 0, n::STATUS_RECT, true);
        self.enable_network();
    }
    unsafe fn enable_network(&self) {
        for id in [CF_KEY, CF_TOKEN, CF_TTL, CF_CACHE, CF_FORGET] {
            EnableWindow(
                GetDlgItem(self.hwnd, id as i32),
                i32::from(self.draft.enabled),
            );
        }
    }
    unsafe fn capture_network(&mut self) -> Result<()> {
        self.draft.route = crate::network::Route::from_index(SendMessageW(
            GetDlgItem(self.hwnd, ROUTE as i32),
            CB_GETCURSEL,
            0,
            0,
        ) as usize)?;
        self.draft.enabled =
            SendMessageW(GetDlgItem(self.hwnd, CF_ENABLED as i32), BM_GETCHECK, 0, 0)
                == BST_CHECKED as isize;
        self.draft.key_id = controls::text(GetDlgItem(self.hwnd, CF_KEY as i32), 256);
        self.draft.token =
            zeroize::Zeroizing::new(controls::text(GetDlgItem(self.hwnd, CF_TOKEN as i32), 4096));
        self.draft.ttl = controls::text(GetDlgItem(self.hwnd, CF_TTL as i32), 10);
        self.draft.cache = SendMessageW(GetDlgItem(self.hwnd, CF_CACHE as i32), BM_GETCHECK, 0, 0)
            == BST_CHECKED as isize;
        self.draft.forget =
            SendMessageW(GetDlgItem(self.hwnd, CF_FORGET as i32), BM_GETCHECK, 0, 0)
                == BST_CHECKED as isize;
        Ok(())
    }
    unsafe fn save_network(&mut self) -> Result<()> {
        self.capture_network()?;
        let draft = std::mem::replace(&mut self.draft, crate::network::Draft::new(&self.network));
        let next = self.network.updated(draft, |raw| {
            Ok(evoparseq_host::identity::protect_secret(raw)?.to_vec())
        })?;
        self.saved_network = Some(next);
        Ok(())
    }
    unsafe fn scroll_to(&mut self, hwnd: HWND, requested: i32) {
        let content = match self.page {
            Page::Session => 1000,
            Page::Settings(0) => crate::network::CONTENT_HEIGHT,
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
            WM_TIMER if wp == 1 => {
                (*pointer).telemetry();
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
                    Page::Settings(0) if id == SAVE || id == IDOK as usize => {
                        match (*pointer).save_network() {
                            Ok(()) => {
                                DestroyWindow(hwnd);
                            }
                            Err(error) => {
                                SetWindowTextW(
                                    GetDlgItem(hwnd, STATUS),
                                    wide(&error.to_string()).as_ptr(),
                                );
                            }
                        };
                    }
                    Page::Settings(0)
                        if id == CF_ENABLED
                            || (id == ROUTE && (wp >> 16) == CBN_SELCHANGE as usize) =>
                    {
                        if let Err(error) = (*pointer).capture_network() {
                            SetWindowTextW(
                                GetDlgItem(hwnd, STATUS),
                                wide(&error.to_string()).as_ptr(),
                            );
                        }
                        if id == ROUTE && (*pointer).draft.route != crate::network::Route::Automatic
                        {
                            (*pointer).draft.enabled = true;
                            SendMessageW(
                                GetDlgItem(hwnd, CF_ENABLED as i32),
                                BM_SETCHECK,
                                BST_CHECKED as usize,
                                0,
                            );
                        }
                        (*pointer).enable_network();
                    }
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
                        if matches!((*pointer).page, Page::Settings(0)) {
                            if let Err(error) = (*pointer).capture_network() {
                                SetWindowTextW(
                                    GetDlgItem(hwnd, STATUS),
                                    wide(&error.to_string()).as_ptr(),
                                );
                                return 0;
                            }
                        }
                        (*pointer).page = Page::Settings(id - TAB);
                        (*pointer).build(hwnd);
                    }
                    Page::Session
                        if (440..443).contains(&id) && wp >> 16 == CBN_SELCHANGE as usize =>
                    {
                        if let Some(window) = &(*pointer).live {
                            let selected =
                                SendDlgItemMessageW(hwnd, id as i32, CB_GETCURSEL, 0, 0) as usize;
                            if selected < copy::DEVICES[id - 440].1.len() {
                                window.panel.change(|s| match id {
                                    440 => {
                                        s.release();
                                        s.x = 0;
                                        s.y = 0;
                                        s.input = SendDlgItemMessageW(
                                            hwnd,
                                            440,
                                            CB_GETITEMDATA,
                                            selected,
                                            0,
                                        ) as u8;
                                    }
                                    441 => s.audio = selected != 0,
                                    _ => s.display = selected as u8,
                                });
                            }
                        }
                    }
                    Page::Session if id == DISCONNECT => {}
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
    fn network_settings_save_masked_dpapi_credentials_and_preserve_drafts_across_tabs() {
        unsafe {
            hook(|hwnd| {
                SendMessageW(GetDlgItem(hwnd, ROUTE as i32), CB_SETCURSEL, 3, 0);
                SendMessageW(
                    hwnd,
                    WM_COMMAND,
                    ROUTE | ((CBN_SELCHANGE as usize) << 16),
                    0,
                );
                assert_ne!(IsWindowEnabled(GetDlgItem(hwnd, CF_TOKEN as i32)), 0);
                assert_ne!(
                    GetWindowLongW(GetDlgItem(hwnd, CF_TOKEN as i32), GWL_STYLE) & ES_PASSWORD,
                    0
                );
                SetWindowTextW(
                    GetDlgItem(hwnd, CF_KEY as i32),
                    wide("fixture-key").as_ptr(),
                );
                SetWindowTextW(
                    GetDlgItem(hwnd, CF_TOKEN as i32),
                    wide("isolated-fixture-token").as_ptr(),
                );
                SetWindowTextW(GetDlgItem(hwnd, CF_TTL as i32), wide("60").as_ptr());
                SendMessageW(hwnd, WM_COMMAND, SAVE, 0);
                assert_ne!(IsWindow(hwnd), 0);
                assert!(!controls::text(GetDlgItem(hwnd, STATUS), 256).is_empty());
                SetWindowTextW(GetDlgItem(hwnd, CF_TTL as i32), wide("3600").as_ptr());
                SendMessageW(hwnd, WM_COMMAND, TAB + 1, 0);
                SendMessageW(hwnd, WM_COMMAND, TAB, 0);
                assert_eq!(
                    SendMessageW(GetDlgItem(hwnd, ROUTE as i32), CB_GETCURSEL, 0, 0),
                    3
                );
                assert_eq!(
                    controls::text(GetDlgItem(hwnd, CF_TOKEN as i32), 4096),
                    "isolated-fixture-token"
                );
                PostMessageW(hwnd, WM_COMMAND, SAVE, 0);
            });
            let saved = Dialog::settings(null_mut(), &Default::default()).unwrap();
            assert!(saved.enabled);
            assert!(saved.route == crate::network::Route::TurnTls);
            assert_eq!(saved.turn_key_id, "fixture-key");
            assert_eq!(
                &*evoparseq_host::identity::unprotect_secret(&saved.protected_api_token).unwrap(),
                b"isolated-fixture-token"
            );
            assert!(!serde_json::to_string(&saved)
                .unwrap()
                .contains("isolated-fixture-token"));
            hook(|hwnd| {
                assert!(controls::text(GetDlgItem(hwnd, CF_TOKEN as i32), 4096).is_empty());
                PostMessageW(hwnd, WM_COMMAND, SAVE, 0);
            });
            let preserved = Dialog::settings(null_mut(), &saved).unwrap();
            assert!(preserved == saved);
            hook(|hwnd| {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            });
            assert!(Dialog::settings(null_mut(), &saved).is_none());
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
                    assert_eq!(
                        IsWindowEnabled(GetDlgItem(hwnd, SAVE as i32)),
                        i32::from(tab == 0)
                    );
                }
                SendMessageW(hwnd, WM_VSCROLL, SB_BOTTOM as usize, 0);
                SendMessageW(hwnd, WM_VSCROLL, SB_TOP as usize, 0);
                SendMessageW(hwnd, WM_MOUSEWHEEL, 120usize << 16, 0);
                PostMessageW(hwnd, WM_COMMAND, BACK, 0);
            });
            Dialog::settings(null_mut(), &Default::default());
            hook(|hwnd| {
                let state = &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Dialog);
                assert!(state
                    .children
                    .iter()
                    .any(|child| controls::text(*child, 1024).contains("RTT: N/A")));
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            });
            Dialog::stats(null_mut(), None);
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
            assert_eq!(Dialog::session(null_mut(), None), Some(DISCONNECT));
            let w = Window::create_native().unwrap();
            w.panel
                .absolute
                .store(true, std::sync::atomic::Ordering::Relaxed);
            *w.panel.stats.lock().unwrap() = Some(evoparseq_host::control::Stats {
                permissions: [true, true, false],
                rtt_us: Some(1234),
                ..Default::default()
            });
            *w.local.lock().unwrap() = "Decode N/A".to_string();
            hook(|hwnd| {
                SendMessageW(hwnd, WM_TIMER, 1, 0);
                assert!(controls::text(GetDlgItem(hwnd, 450), 512).contains("1.23 ms"));
                assert_eq!(IsWindowEnabled(GetDlgItem(hwnd, 442)), 0);
                assert_eq!(SendDlgItemMessageW(hwnd, 440, CB_GETCOUNT, 0, 0), 4);
                for i in [440, 441] {
                    assert_ne!(IsWindowEnabled(GetDlgItem(hwnd, i)), 0);
                    SendDlgItemMessageW(hwnd, i, CB_SETCURSEL, 1, 0);
                    SendMessageW(
                        hwnd,
                        WM_COMMAND,
                        i as usize | ((CBN_SELCHANGE as usize) << 16),
                        0,
                    );
                }
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            });
            Dialog::session(w.handle(), Some(w.clone()));
            assert!(w.panel.state().audio);
            assert_eq!(w.panel.state().input, evoparseq_host::control::ABSOLUTE);
            w.close();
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
                turn: Default::default(),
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
