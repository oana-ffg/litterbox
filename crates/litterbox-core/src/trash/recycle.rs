//! Moves things to the Recycle Bin, and never deletes what does not fit in it.
use anyhow::{Context, Result, ensure};
use std::{
    os::windows::ffi::OsStrExt,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use windows::{
    Win32::{
        Foundation::E_ABORT,
        System::Com::{
            CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
            IBindCtx,
        },
        UI::Shell::{
            FOF_NO_UI, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation,
            IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
            SHCreateItemFromParsingName, TSF_DELETE_RECYCLE_IF_POSSIBLE,
        },
    },
    core::{HRESULT, PCWSTR, Ref, Result as Answer, implement},
};

/// Windows says right before each deletion whether the item goes to the Recycle Bin. The rest is
/// refused here.
#[implement(IFileOperationProgressSink)]
struct OnlyRecycle {
    recycled: Arc<AtomicBool>,
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for OnlyRecycle_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Answer<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            return Err(E_ABORT.into());
        }
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        result: HRESULT,
        recycled: Ref<IShellItem>,
    ) -> Answer<()> {
        if result.is_ok() && !recycled.is_null() {
            self.recycled.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    fn StartOperations(&self) -> Answer<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Answer<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Answer<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Answer<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Answer<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Answer<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Answer<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Answer<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Answer<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Answer<()> {
        Ok(())
    }
}

pub fn put(path: &Path) -> Result<()> {
    // COM settings belong to a thread, so this uses its own.
    std::thread::scope(|scope| scope.spawn(|| recycle(path)).join())
        .map_err(|_| anyhow::anyhow!("Windows' file operation crashed"))?
}

fn recycle(path: &Path) -> Result<()> {
    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            // SAFETY: pairs with the successful call below, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let recycled = Arc::new(AtomicBool::new(false));
    // SAFETY: `name` is null-terminated and outlives the calls, and COM is ready on this thread
    // until `_com` is dropped, after every interface.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _com = Com;
        let item: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None::<&IBindCtx>)
                .context("Windows cannot open it. Its path may be too long")?;
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        operation.SetOperationFlags(FOF_NO_UI | FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE)?;
        let sink: IFileOperationProgressSink = OnlyRecycle {
            recycled: Arc::clone(&recycled),
        }
        .into();
        operation.DeleteItem(&item, &sink)?;
        operation
            .PerformOperations()
            .context("It does not fit in the Recycle Bin, or is in use")?;
        ensure!(
            !operation.GetAnyOperationsAborted()?.as_bool(),
            "It does not fit in the Recycle Bin, or is in use"
        );
    }
    ensure!(
        recycled.load(Ordering::SeqCst),
        "Windows did not say that it is in the Recycle Bin"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{trash, volumes};

    #[test]
    fn recycles_and_purges_a_folder() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let folder = folder
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();
        let folder = Path::new(&folder).join("litterbox test");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("file"), vec![1; 100_000]).unwrap();
        trash::put(&folder).unwrap();
        assert!(!folder.exists());
        let drives = volumes::list().unwrap();
        let drive = volumes::containing(&drives, &folder.to_string_lossy()).unwrap();
        let listed = trash::list(drive).unwrap();
        let item = listed
            .iter()
            .find(|item| item.original.as_deref().map(Path::new) == Some(&folder))
            .unwrap();
        let choice = trash::Choice {
            path: item.path.clone(),
            trashed_at: item.trashed_at,
        };
        let outcome = trash::purge(drive, &[choice]).remove(0);
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(!Path::new(&item.path).exists());
    }

    /// Network drives have no Recycle Bin, so Windows would delete for good.
    #[test]
    #[ignore = "needs an administrator, who can reach this computer's drives over the network"]
    fn refuses_what_cannot_be_recycled() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file");
        std::fs::write(&file, "x").unwrap();
        let shared = file.to_string_lossy().replacen(":\\", "$\\", 1);
        let shared = Path::new(r"\\localhost").join(shared);
        assert!(shared.exists(), "{} is not shared", shared.display());
        assert!(put(&shared).is_err());
        assert!(file.exists());
    }
}
