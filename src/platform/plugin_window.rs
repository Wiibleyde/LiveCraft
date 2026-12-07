//! Our own window around a plug-in's editor: Windows only so far,
//! elsewhere none opens and the plug-in says it has no window.

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    thread_local! {
        static CLOSED: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
    }

    const CLASS: &str = "LiveCraftPluginEditor\0";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_CLOSE {
            // The plug-in lets go of its part before the window goes.
            CLOSED.with(|c| c.borrow_mut().push(hwnd as isize));
            return 0;
        }
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }

    fn outer_size(w: u32, h: u32) -> (i32, i32) {
        let mut r = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        unsafe { AdjustWindowRectEx(&mut r, WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU, 0, 0) };
        (r.right - r.left, r.bottom - r.top)
    }

    pub fn create_window(title: &str, w: u32, h: u32) -> Option<isize> {
        let class: Vec<u16> = CLASS.encode_utf16().collect();
        let module = unsafe { GetModuleHandleW(std::ptr::null()) };
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: module,
            hIcon: std::ptr::null_mut(),
            hCursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) },
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        // Registering twice fails harmlessly.
        unsafe { RegisterClassW(&wc) };
        let (ow, oh) = outer_size(w, h);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                wide(title).as_ptr(),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                ow,
                oh,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                module,
                std::ptr::null(),
            )
        };
        (!hwnd.is_null()).then_some(hwnd as isize)
    }

    pub fn show_window(hwnd: isize) {
        unsafe { ShowWindow(hwnd as HWND, SW_SHOWNORMAL) };
    }

    pub fn destroy_window(hwnd: isize) {
        unsafe { DestroyWindow(hwnd as HWND) };
    }

    pub fn resize_window(hwnd: isize, w: u32, h: u32) {
        let (ow, oh) = outer_size(w, h);
        unsafe { SetWindowPos(hwnd as HWND, std::ptr::null_mut(), 0, 0, ow, oh, SWP_NOMOVE | SWP_NOZORDER) };
    }

    pub fn take_closed() -> Vec<isize> {
        CLOSED.with(|c| std::mem::take(&mut *c.borrow_mut()))
    }

    pub fn pump() {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(not(windows))]
mod win {
    pub fn create_window(_: &str, _: u32, _: u32) -> Option<isize> {
        None
    }
    pub fn show_window(_: isize) {}
    pub fn destroy_window(_: isize) {}
    pub fn resize_window(_: isize, _: u32, _: u32) {}
    pub fn take_closed() -> Vec<isize> {
        Vec::new()
    }
    pub fn pump() {}
}

pub use win::*;
