//! A shared LocalSystem image must not be replaceable by ordinary users.
use super::*;
use std::os::windows::fs::MetadataExt;

fn trusted(sid: PSID) -> bool {
    unsafe {
        let mut text = null_mut();
        if ConvertSidToStringSidW(sid, &mut text) == 0 {
            return false;
        }
        let value = from_wide(text);
        LocalFree(text.cast());
        const TRUSTED_INSTALLER: &str =
            "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
        matches!(
            value.to_str(),
            Some("S-1-5-18" | "S-1-5-32-544" | TRUSTED_INSTALLER)
        )
    }
}

fn protected(path: &Path, target: bool) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "不支持重解析点"
    );
    let mut desc = null_mut();
    let mut owner = null_mut();
    let mut acl = null_mut();
    // Ancestors may allow creating siblings, but not replacing existing children.
    let mut mask =
        DELETE | WRITE_DAC | WRITE_OWNER | FILE_DELETE_CHILD | GENERIC_ALL | GENERIC_WRITE;
    if target {
        mask |= FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_ATTRIBUTES | FILE_WRITE_EA;
    }
    unsafe {
        let code = GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut desc,
        );
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32).into());
        }
        let safe = !acl.is_null()
            && trusted(owner)
            && (0..(*acl).AceCount).all(|i| {
                let mut ptr = null_mut();
                if GetAce(acl, i.into(), &mut ptr) == 0 {
                    return false;
                }
                let header = &*ptr.cast::<ACE_HEADER>();
                if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 || header.AceType == 1 {
                    return true; // inherit-only or ACCESS_DENIED_ACE
                }
                if header.AceType != 0 {
                    return false;
                }
                let ace = ptr.cast::<ACCESS_ALLOWED_ACE>();
                (*ace).Mask & mask == 0 || trusted(std::ptr::addr_of_mut!((*ace).SidStart).cast())
            });
        LocalFree(desc);
        ensure!(safe, "目录或文件允许普通用户修改：{}", path.display());
    }
    Ok(())
}

pub(super) fn prepare(dir: &Path) -> Result<()> {
    ensure!(
        platform::admin() && dir.is_absolute() && dir.parent().is_some(),
        "安装路径无效"
    );
    let root = dir.ancestors().last().unwrap();
    let private = install_dir()?;
    ensure!(
        !dir.starts_with(&private) && !private.starts_with(dir),
        "安装目录与服务数据目录冲突"
    );
    ensure!(
        unsafe { GetDriveTypeW(wide(root).as_ptr()) } == 3,
        "请选择本地固定磁盘"
    );
    for p in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if !p.try_exists()? {
            secured(
                "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;GRGX;;;BU)",
                |attr| {
                    if unsafe { CreateDirectoryW(wide(p).as_ptr(), attr) } == 0 {
                        return Err(io::Error::last_os_error().into());
                    }
                    Ok(())
                },
            )?;
        }
        protected(p, p == dir)?;
    }
    for item in fs::read_dir(dir)? {
        protected(&item?.path(), true)?;
    }
    Ok(())
}

#[test]
fn program_files_is_protected() -> Result<()> {
    let dir = install_dir()?;
    protected(dir.parent().unwrap(), true)?;
    protected(dir.ancestors().last().unwrap(), false)
}
