//! Injectable native folder picker abstraction + zero-dependency Win32 COM implementation.
//!
//! Primary Win32 implementation: modern `IFileOpenDialog` + `FOS_PICKFOLDERS` (hand-written
//! SDK-verified COM vtables over `ole32`/`shell32`, zero new crate dependencies).
//! Fallback Win32 implementation: `SHBrowseForFolderW` (`BIF_NEWDIALOGSTYLE | BIF_RETURNONLYFSDIRS`)
//! with `BFFM_SETSELECTIONW` initial directory support.
//!
//! Always runs on a dedicated worker thread with its own STA COM apartment (`CoInitializeEx` +
//! RAII `CoUninitialize`) so the main UI event loop never blocks. Headless unit tests inject a
//! mock [`FolderPickerProvider`] and NEVER open a real OS dialog.

use std::path::PathBuf;

/// Outcome returned from the native folder picker worker thread to the main event loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderPickOutcome {
    Selected(PathBuf),
    Cancelled,
    Failed(String),
}

/// Injectable folder picker provider trait so headless tests use deterministic fakes while
/// production uses [`Win32FolderPicker`].
pub trait FolderPickerProvider: Send + Sync {
    fn pick_folder(
        &self,
        owner_hwnd: Option<isize>,
        initial_dir: Option<PathBuf>,
    ) -> FolderPickOutcome;
}

/// Production Windows native folder picker (`IFileOpenDialog` + `SHBrowseForFolderW` fallback).
#[derive(Debug, Default, Clone, Copy)]
pub struct Win32FolderPicker;

impl FolderPickerProvider for Win32FolderPicker {
    fn pick_folder(
        &self,
        owner_hwnd: Option<isize>,
        initial_dir: Option<PathBuf>,
    ) -> FolderPickOutcome {
        #[cfg(windows)]
        {
            win32::pick_folder_blocking(owner_hwnd, initial_dir)
        }
        #[cfg(not(windows))]
        {
            let _ = (owner_hwnd, initial_dir);
            FolderPickOutcome::Failed("Bu platformda yerel klasör seçici desteklenmiyor.".into())
        }
    }
}

#[cfg(windows)]
mod win32 {
    use super::FolderPickOutcome;
    use std::{ffi::c_void, path::PathBuf, ptr};

    pub type HResult = i32;
    pub type Hwnd = *mut c_void;

    const S_OK: HResult = 0;
    const S_FALSE: HResult = 1;
    const RPC_E_CHANGED_MODE: HResult = 0x8001_0106_u32 as i32;
    const HRESULT_ERROR_CANCELLED: HResult = 0x8007_04C7_u32 as i32;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;

    // ShObjIdl_core.h verified flags:
    const FOS_NOCHANGEDIR: u32 = 0x0000_0008;
    const FOS_PICKFOLDERS: u32 = 0x0000_0020;
    const FOS_FORCEFILESYSTEM: u32 = 0x0000_0040;
    const FOS_PATHMUSTEXIST: u32 = 0x0000_0800;
    const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

    // ShlObj_core.h verified fallback flags:
    const BIF_RETURNONLYFSDIRS: u32 = 0x0000_0001;
    const BIF_NEWDIALOGSTYLE: u32 = 0x0000_0040;
    const BFFM_INITIALIZED: u32 = 1;
    const BFFM_SETSELECTIONW: u32 = 0x0400 + 103; // WM_USER + 103

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct Guid {
        pub data1: u32,
        pub data2: u16,
        pub data3: u16,
        pub data4: [u8; 8],
    }

    // DC1C5A9C-E88A-4DDE-A5A1-60F82A20AEF7 (ShObjIdl_core.h)
    pub(super) const CLSID_FILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xDC1C_5A9C,
        data2: 0xE88A,
        data3: 0x4DDE,
        data4: [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7],
    };

    // D57C7288-D4AD-4768-BE02-9D969532D960 (ShObjIdl_core.h)
    pub(super) const IID_IFILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xD57C_7288,
        data2: 0xD4AD,
        data3: 0x4768,
        data4: [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60],
    };

    // 43826D1E-E718-42EE-BC55-A1E261C37BFE (ShObjIdl_core.h)
    pub(super) const IID_ISHELL_ITEM: Guid = Guid {
        data1: 0x4382_6D1E,
        data2: 0xE718,
        data3: 0x42EE,
        data4: [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE],
    };

    #[repr(C)]
    pub(super) struct IShellItem {
        lp_vtbl: *const IShellItemVtbl,
    }

    #[repr(C)]
    pub(super) struct IShellItemVtbl {
        // IUnknown (0..2)
        pub query_interface: unsafe extern "system" fn(
            *mut IShellItem,
            *const Guid,
            *mut *mut c_void,
        ) -> HResult,
        pub add_ref: unsafe extern "system" fn(*mut IShellItem) -> u32,
        pub release: unsafe extern "system" fn(*mut IShellItem) -> u32,
        // IShellItem (3..7)
        pub bind_to_handler: *const c_void,
        pub get_parent: *const c_void,
        pub get_display_name:
            unsafe extern "system" fn(*mut IShellItem, u32, *mut *mut u16) -> HResult,
        pub get_attributes: *const c_void,
        pub compare: *const c_void,
    }

    #[repr(C)]
    pub(super) struct IFileOpenDialog {
        lp_vtbl: *const IFileOpenDialogVtbl,
    }

    #[repr(C)]
    pub(super) struct IFileOpenDialogVtbl {
        // IUnknown (0..2)
        pub query_interface: unsafe extern "system" fn(
            *mut IFileOpenDialog,
            *const Guid,
            *mut *mut c_void,
        ) -> HResult,
        pub add_ref: unsafe extern "system" fn(*mut IFileOpenDialog) -> u32,
        pub release: unsafe extern "system" fn(*mut IFileOpenDialog) -> u32,
        // IModalWindow (3)
        pub show: unsafe extern "system" fn(*mut IFileOpenDialog, Hwnd) -> HResult,
        // IFileDialog (4..26)
        pub set_file_types: *const c_void,
        pub set_file_type_index: *const c_void,
        pub get_file_type_index: *const c_void,
        pub advise: *const c_void,
        pub unadvise: *const c_void,
        pub set_options: unsafe extern "system" fn(*mut IFileOpenDialog, u32) -> HResult,
        pub get_options: unsafe extern "system" fn(*mut IFileOpenDialog, *mut u32) -> HResult,
        pub set_default_folder:
            unsafe extern "system" fn(*mut IFileOpenDialog, *mut IShellItem) -> HResult,
        pub set_folder: unsafe extern "system" fn(*mut IFileOpenDialog, *mut IShellItem) -> HResult,
        pub get_folder: *const c_void,
        pub get_current_selection: *const c_void,
        pub set_file_name: *const c_void,
        pub get_file_name: *const c_void,
        pub set_title: unsafe extern "system" fn(*mut IFileOpenDialog, *const u16) -> HResult,
        pub set_ok_button_label:
            unsafe extern "system" fn(*mut IFileOpenDialog, *const u16) -> HResult,
        pub set_file_name_label: *const c_void,
        pub get_result:
            unsafe extern "system" fn(*mut IFileOpenDialog, *mut *mut IShellItem) -> HResult,
        pub add_place: *const c_void,
        pub set_default_extension: *const c_void,
        pub close: *const c_void,
        pub set_client_guid: *const c_void,
        pub clear_client_data: *const c_void,
        pub set_filter: *const c_void,
        // IFileOpenDialog (27..28)
        pub get_results: *const c_void,
        pub get_selected_items: *const c_void,
    }

    type BrowseCallbackProc =
        unsafe extern "system" fn(hwnd: Hwnd, umsg: u32, lparam: isize, lpdata: isize) -> i32;

    #[repr(C)]
    pub(super) struct BrowseInfoW {
        pub hwnd_owner: Hwnd,
        pub pidl_root: *const c_void,
        pub psz_display_name: *mut u16,
        pub lpsz_title: *const u16,
        pub ul_flags: u32,
        pub lpfn: Option<BrowseCallbackProc>,
        pub l_param: isize,
        pub i_image: i32,
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> HResult;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HResult;
        fn CoTaskMemFree(pv: *mut c_void);
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHCreateItemFromParsingName(
            psz_path: *const u16,
            pbc: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HResult;
        fn SHBrowseForFolderW(lpbi: *mut BrowseInfoW) -> *mut c_void;
        fn SHGetPathFromIDListW(pidl: *const c_void, psz_path: *mut u16) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendMessageW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
    }

    struct ComApartment {
        should_uninit: bool,
    }

    impl ComApartment {
        fn init_sta() -> Result<Self, HResult> {
            let hr = unsafe {
                CoInitializeEx(
                    ptr::null_mut(),
                    COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
                )
            };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(hr)
            }
        }
    }

    impl Drop for ComApartment {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct FileOpenDialogGuard(*mut IFileOpenDialog);
    impl Drop for FileOpenDialogGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    ((*(*self.0).lp_vtbl).release)(self.0);
                }
            }
        }
    }

    struct ShellItemGuard(*mut IShellItem);
    impl Drop for ShellItemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    ((*(*self.0).lp_vtbl).release)(self.0);
                }
            }
        }
    }

    struct CoTaskMemGuard(*mut c_void);
    impl Drop for CoTaskMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CoTaskMemFree(self.0) };
            }
        }
    }

    pub(super) fn encode_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) unsafe fn decode_wide_ptr(ptr: *const u16) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while unsafe { *ptr.add(len) } != 0 {
            len += 1;
            if len > 32_768 {
                break;
            }
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        String::from_utf16(slice).ok()
    }

    unsafe extern "system" fn browse_callback(
        hwnd: Hwnd,
        umsg: u32,
        _lparam: isize,
        lpdata: isize,
    ) -> i32 {
        if umsg == BFFM_INITIALIZED && lpdata != 0 {
            unsafe {
                let _ = SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, lpdata);
            }
        }
        0
    }

    pub fn pick_folder_blocking(
        owner_hwnd: Option<isize>,
        initial_dir: Option<PathBuf>,
    ) -> FolderPickOutcome {
        let _com = match ComApartment::init_sta() {
            Ok(com) => com,
            Err(hr) => {
                return FolderPickOutcome::Failed(format!(
                    "COM başlatılamadı (0x{:08X})",
                    hr as u32
                ));
            }
        };

        let hwnd = owner_hwnd.map_or(ptr::null_mut(), |h| h as Hwnd);

        match pick_via_file_open_dialog(hwnd, initial_dir.as_deref()) {
            Ok(outcome) => outcome,
            Err(primary_hr) => {
                // Fallback to classic SHBrowseForFolderW if IFileOpenDialog could not initialize/show.
                match pick_via_sh_browse_for_folder(hwnd, initial_dir.as_deref()) {
                    Ok(outcome) => outcome,
                    Err(fallback_msg) => FolderPickOutcome::Failed(format!(
                        "IFileOpenDialog 0x{:08X}; {fallback_msg}",
                        primary_hr as u32
                    )),
                }
            }
        }
    }

    fn pick_via_file_open_dialog(
        hwnd: Hwnd,
        initial_dir: Option<&std::path::Path>,
    ) -> Result<FolderPickOutcome, HResult> {
        let mut raw_dialog: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_FILE_OPEN_DIALOG,
                ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_IFILE_OPEN_DIALOG,
                &mut raw_dialog,
            )
        };
        if hr < 0 || raw_dialog.is_null() {
            return Err(hr);
        }
        let dialog = FileOpenDialogGuard(raw_dialog.cast::<IFileOpenDialog>());
        let vtbl = unsafe { &*(*dialog.0).lp_vtbl };

        let mut opts: u32 = 0;
        let hr = unsafe { (vtbl.get_options)(dialog.0, &mut opts) };
        if hr < 0 {
            return Err(hr);
        }
        let wanted = opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR;
        let hr = unsafe { (vtbl.set_options)(dialog.0, wanted) };
        if hr < 0 {
            return Err(hr);
        }

        let title = encode_wide("Çalışma klasörü seç");
        let _ = unsafe { (vtbl.set_title)(dialog.0, title.as_ptr()) };

        let ok_label = encode_wide("Klasörü seç");
        let _ = unsafe { (vtbl.set_ok_button_label)(dialog.0, ok_label.as_ptr()) };

        if let Some(dir) = initial_dir {
            let dir_wide = encode_wide(&dir.to_string_lossy());
            let mut raw_item: *mut c_void = ptr::null_mut();
            let item_hr = unsafe {
                SHCreateItemFromParsingName(
                    dir_wide.as_ptr(),
                    ptr::null_mut(),
                    &IID_ISHELL_ITEM,
                    &mut raw_item,
                )
            };
            if item_hr >= 0 && !raw_item.is_null() {
                let item = ShellItemGuard(raw_item.cast::<IShellItem>());
                let set_hr = unsafe { (vtbl.set_folder)(dialog.0, item.0) };
                if set_hr < 0 {
                    let _ = unsafe { (vtbl.set_default_folder)(dialog.0, item.0) };
                }
            }
        }

        let show_hr = unsafe { (vtbl.show)(dialog.0, hwnd) };
        if show_hr == HRESULT_ERROR_CANCELLED {
            return Ok(FolderPickOutcome::Cancelled);
        }
        if show_hr < 0 {
            return Err(show_hr);
        }

        let mut result_ptr: *mut IShellItem = ptr::null_mut();
        let hr = unsafe { (vtbl.get_result)(dialog.0, &mut result_ptr) };
        if hr < 0 || result_ptr.is_null() {
            return Err(hr);
        }
        let result_item = ShellItemGuard(result_ptr);
        let item_vtbl = unsafe { &*(*result_item.0).lp_vtbl };

        let mut psz_path: *mut u16 = ptr::null_mut();
        let hr = unsafe { (item_vtbl.get_display_name)(result_item.0, SIGDN_FILESYSPATH, &mut psz_path) };
        if hr < 0 || psz_path.is_null() {
            return Err(hr);
        }
        let _path_mem = CoTaskMemGuard(psz_path.cast::<c_void>());
        match unsafe { decode_wide_ptr(psz_path) } {
            Some(path_str) if !path_str.is_empty() => {
                Ok(FolderPickOutcome::Selected(PathBuf::from(path_str)))
            }
            _ => Err(-1),
        }
    }

    fn pick_via_sh_browse_for_folder(
        hwnd: Hwnd,
        initial_dir: Option<&std::path::Path>,
    ) -> Result<FolderPickOutcome, &'static str> {
        let mut display_buf = [0u16; 260];
        let title = encode_wide("Çalışma klasörü seç");
        let initial_wide = initial_dir.map(|d| encode_wide(&d.to_string_lossy()));

        let mut bi = BrowseInfoW {
            hwnd_owner: hwnd,
            pidl_root: ptr::null(),
            psz_display_name: display_buf.as_mut_ptr(),
            lpsz_title: title.as_ptr(),
            ul_flags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            lpfn: initial_wide.as_ref().map(|_| browse_callback as BrowseCallbackProc),
            l_param: initial_wide
                .as_ref()
                .map_or(0, |w| w.as_ptr() as isize),
            i_image: 0,
        };

        let pidl = unsafe { SHBrowseForFolderW(&mut bi) };
        if pidl.is_null() {
            return Ok(FolderPickOutcome::Cancelled);
        }
        let _pidl_guard = CoTaskMemGuard(pidl);

        let mut path_buf = [0u16; 32_768];
        let ok = unsafe { SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr()) };
        if ok == 0 {
            return Err("SHGetPathFromIDListW başarısız");
        }
        match unsafe { decode_wide_ptr(path_buf.as_ptr()) } {
            Some(s) if !s.is_empty() => Ok(FolderPickOutcome::Selected(PathBuf::from(s))),
            _ => Err("Seçilen klasör çözümlenemedi"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeFolderPicker {
        outcome: FolderPickOutcome,
    }

    impl FolderPickerProvider for FakeFolderPicker {
        fn pick_folder(
            &self,
            _owner_hwnd: Option<isize>,
            _initial_dir: Option<PathBuf>,
        ) -> FolderPickOutcome {
            self.outcome.clone()
        }
    }

    #[test]
    fn injectable_fake_provider_works_without_opening_os_dialog() {
        let picker = FakeFolderPicker {
            outcome: FolderPickOutcome::Selected(PathBuf::from(r"C:\projeler\Miny")),
        };
        assert_eq!(
            picker.pick_folder(Some(1234), Some(PathBuf::from(r"C:\"))),
            FolderPickOutcome::Selected(PathBuf::from(r"C:\projeler\Miny"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn win32_com_vtable_and_guid_layouts_match_windows_sdk() {
        use std::mem::size_of;
        assert_eq!(size_of::<win32::Guid>(), 16);
        let slot_size = size_of::<usize>();
        assert_eq!(
            size_of::<win32::IShellItemVtbl>(),
            8 * slot_size,
            "IShellItemVtbl must have exactly 8 slots (3 IUnknown + 5 IShellItem)"
        );
        assert_eq!(
            size_of::<win32::IFileOpenDialogVtbl>(),
            29 * slot_size,
            "IFileOpenDialogVtbl must have exactly 29 slots (3 IUnknown + 1 IModalWindow + 23 IFileDialog + 2 IFileOpenDialog)"
        );
        assert_eq!(win32::CLSID_FILE_OPEN_DIALOG.data1, 0xDC1C_5A9C);
        assert_eq!(win32::IID_IFILE_OPEN_DIALOG.data1, 0xD57C_7288);
        assert_eq!(win32::IID_ISHELL_ITEM.data1, 0x4382_6D1E);

        let wide = win32::encode_wide(r"C:\Çalışma Klasörü\Miny");
        let decoded = unsafe { win32::decode_wide_ptr(wide.as_ptr()) };
        assert_eq!(decoded.as_deref(), Some(r"C:\Çalışma Klasörü\Miny"));
    }
}
