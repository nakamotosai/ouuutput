//! 共享 Win32 ABI 结构体与跨模块复用的 user32 声明。
//!
//! 统一放在一处可消除多模块各自声明同名 `extern "system"` 引起的
//! `clashing_extern_declarations` 告警（不同模块的同名私有结构体会被 Rust 视为不同类型）。

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
pub(crate) struct Msg {
    pub hwnd: isize,
    pub message: u32,
    pub w_param: usize,
    pub l_param: isize,
    pub time: u32,
    pub pt_x: i32,
    pub pt_y: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct GuiThreadInfo {
    pub cb_size: u32,
    pub flags: u32,
    pub hwnd_active: isize,
    pub hwnd_focus: isize,
    pub hwnd_capture: isize,
    pub hwnd_menu_owner: isize,
    pub hwnd_move_size: isize,
    pub hwnd_caret: isize,
    pub rc_caret: Rect,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct KeybdInput {
    pub w_vk: u16,
    pub w_scan: u16,
    pub dw_flags: u32,
    pub time: u32,
    pub dw_extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct MouseInput {
    pub dx: i32,
    pub dy: i32,
    pub mouse_data: u32,
    pub dw_flags: u32,
    pub time: u32,
    pub dw_extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct HardwareInput {
    pub u_msg: u32,
    pub w_param_l: u16,
    pub w_param_h: u16,
}

#[repr(C)]
pub(crate) union InputUnion {
    pub mi: MouseInput,
    pub ki: KeybdInput,
    #[allow(dead_code)]
    pub hi: HardwareInput,
}

#[repr(C)]
pub(crate) struct Input {
    pub type_: u32,
    pub u: InputUnion,
}

/// 编译期断言：x64 下 Win32 `INPUT` 必须是 40 字节（否则 `SendInput` 返回错误 87）。
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<Input>() == 40);

#[link(name = "user32")]
extern "system" {
    pub(crate) fn GetMessageW(lpmsg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
    pub(crate) fn TranslateMessage(lpmsg: *const Msg) -> i32;
    pub(crate) fn DispatchMessageW(lpmsg: *const Msg) -> isize;
    pub(crate) fn GetGUIThreadInfo(id_thread: u32, pgui: *mut GuiThreadInfo) -> i32;
    pub(crate) fn SendInput(c_inputs: u32, p_inputs: *const Input, cb_size: i32) -> u32;
}
