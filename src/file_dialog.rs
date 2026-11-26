use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};

use windows::{
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND},
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
        UI::Shell::{
            Common::COMDLG_FILTERSPEC, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
            FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
            FileOpenDialog, IFileOpenDialog, IShellItem, SIGDN_FILESYSPATH,
        },
    },
    core::{HRESULT, PCWSTR, Result, w},
};

use crate::playlist::file_patterns;

pub fn choose(owner: HWND, folder: bool) -> Result<Vec<PathBuf>> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let mut flags = dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR;
        flags |= FOS_PATHMUSTEXIST;
        if folder {
            flags |= FOS_PICKFOLDERS;
            dialog.SetTitle(w!("Pilih folder musik atau video"))?;
        } else {
            flags |= FOS_FILEMUSTEXIST | FOS_ALLOWMULTISELECT;
            dialog.SetTitle(w!("Pilih musik atau video"))?;
            let patterns: Vec<u16> = file_patterns().encode_utf16().chain([0]).collect();
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: w!("Musik dan video"),
                pszSpec: PCWSTR(patterns.as_ptr()),
            }])?;
        }
        dialog.SetOptions(flags)?;
        if let Err(error) = dialog.Show(Some(owner)) {
            if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                return Ok(Vec::new());
            }
            return Err(error);
        }
        if folder {
            return Ok(vec![item_path(&dialog.GetResult()?)?]);
        }
        let items = dialog.GetResults()?;
        (0..items.GetCount()?)
            .map(|index| item_path(&items.GetItemAt(index)?))
            .collect()
    }
}

fn item_path(item: &IShellItem) -> Result<PathBuf> {
    unsafe {
        let path = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let result = PathBuf::from(OsString::from_wide(PCWSTR(path.0).as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        Ok(result)
    }
}
