//! A per-launch, non-inheriting deny entry on a pinned NTFS object.
//! The only constructor requires the test's disposable Home.
use super::token::Marker;
use std::{
    fs::File,
    io,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::SystemServices::{ACCESS_DENIED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION},
};

struct Local(*mut std::ffi::c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: GetSecurityInfo and SetEntriesInAclW allocate with LocalAlloc.
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn ok(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as _))
    }
}

fn edit(file: &File, marker: &Marker, rights: u32) -> io::Result<()> {
    let mut descriptor = null_mut();
    let mut dacl = null_mut();
    let mut updated = null_mut();
    let handle = file.as_raw_handle();
    // SAFETY: Both ACLs remain live through the write. Only the DACL of this
    // open object is set. Do not propagate changes into its descendants.
    unsafe {
        ok(GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        ))?;
        let _old = Local(descriptor);
        if dacl.is_null() {
            return Err(io::Error::other("null DACL"));
        }
        let _new;
        if rights == 0 {
            // REVOKE_ACCESS does not remove a deny ACE. Match our own
            // explicit deny by SID, leaving the rest of the live DACL intact.
            for index in (0..u32::from((*dacl).AceCount)).rev() {
                let mut raw = null_mut();
                if GetAce(dacl, index, &mut raw) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let header = &*raw.cast::<ACE_HEADER>();
                if u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE && header.AceFlags == 0 {
                    let ace = raw.cast::<ACCESS_DENIED_ACE>();
                    if EqualSid((&raw mut (*ace).SidStart).cast(), marker.ptr()) != 0
                        && DeleteAce(dacl, index) == 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                }
            }
            updated = dacl;
        } else {
            let mut entry = EXPLICIT_ACCESS_W {
                grfAccessMode: DENY_ACCESS,
                grfAccessPermissions: rights,
                ..Default::default()
            };
            BuildTrusteeWithSidW(&mut entry.Trustee, marker.ptr());
            ok(SetEntriesInAclW(1, &entry, dacl, &mut updated))?;
            _new = Local(updated.cast());
        }
        let mut sd = SECURITY_DESCRIPTOR::default();
        let ptr = (&raw mut sd).cast();
        if InitializeSecurityDescriptor(ptr, SECURITY_DESCRIPTOR_REVISION) == 0
            || SetSecurityDescriptorDacl(ptr, 1, updated, 0) == 0
            || SetKernelObjectSecurity(handle, DACL_SECURITY_INFORMATION, ptr) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

pub(super) struct Lease {
    pub marker: Marker,
    files: Vec<File>,
}

impl Lease {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            marker: Marker::new()?,
            files: vec![],
        })
    }
    pub fn protect(
        &mut self,
        temp: &tempfile::TempDir,
        path: &Path,
        rights: u32,
    ) -> io::Result<()> {
        let home = temp.path().canonicalize()?.join("home");
        if !path.starts_with(&home) || path.canonicalize()? != path {
            return Err(io::Error::other("outside isolated physical Home"));
        }
        let file = File::options()
            .access_mode(READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("reparse point"));
        }
        edit(&file, &self.marker, rights)?;
        self.files.push(file);
        Ok(())
    }

    pub fn release(&mut self) -> io::Result<()> {
        while let Some(file) = self.files.last() {
            // Re-read, removing only this marker. Other terminals can still be live.
            edit(file, &self.marker, 0)?;
            self.files.pop();
        }
        Ok(())
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if let Err(error) = self.release() {
            eprintln!("failed to release isolated ACL: {error}");
        }
    }
}
