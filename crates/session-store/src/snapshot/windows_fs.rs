//! Windows owner-only permissions and ownership checks for the snapshot subtree.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, GENERIC_ALL, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SET_ACCESS,
    SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
#[cfg(test)]
use windows_sys::Win32::Security::{ACCESS_ALLOWED_ACE, ACE_HEADER, GetAce};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, EqualSid, GetLengthSid, GetTokenInformation,
    OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Selects whether the current-user-only access rule inherits into children.
pub(super) enum AccessControlTarget {
    Directory,
    File,
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: OpenProcessToken returned this non-null owned handle and Drop runs once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

struct OwnedAcl(*mut ACL);

impl Drop for OwnedAcl {
    fn drop(&mut self) {
        // SAFETY: SetEntriesInAclW allocates the ACL with LocalAlloc for LocalFree ownership.
        unsafe {
            LocalFree(self.0.cast());
        }
    }
}

struct OwnedSid(Vec<u8>);

impl OwnedSid {
    fn as_psid(&self) -> PSID {
        self.0.as_ptr().cast_mut().cast()
    }
}

/// Copies the current process user's SID out of the process token.
fn current_user_sid() -> std::io::Result<OwnedSid> {
    let mut token = null_mut();
    // SAFETY: GetCurrentProcess is a pseudo-handle; `&mut token` is the out-parameter the API
    // writes on success, and OwnedHandle closes it exactly once.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(windows_step_error("OpenProcessToken"));
    }
    let token = OwnedHandle(token);
    let mut required = 0;
    // SAFETY: The first probe passes a null buffer so the API reports the required byte count.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            null_mut(),
            /*TokenInformationLength*/ 0,
            &mut required,
        );
    }
    if required == 0 {
        return Err(windows_step_error("GetTokenInformation size probe"));
    }
    let words = (required as usize).div_ceil(std::mem::size_of::<usize>());
    let mut token_information = vec![0_usize; words];
    // SAFETY: `token_information` is a writable buffer of at least `required` bytes and stays
    // alive for the call; ReturnLength points at a local u32.
    if unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            token_information.as_mut_ptr().cast::<c_void>(),
            required,
            &mut required,
        )
    } == 0
    {
        return Err(windows_step_error("GetTokenInformation"));
    }
    // SAFETY: GetTokenInformation succeeded with TokenUser, so the buffer starts with TOKEN_USER
    // and its SID pointer remains valid while `token_information` is alive.
    let token_user = unsafe { &*token_information.as_ptr().cast::<TOKEN_USER>() };
    // SAFETY: TokenUser's SID is a valid SID; GetLengthSid returns its byte length.
    let sid_len = unsafe { GetLengthSid(token_user.User.Sid) } as usize;
    if sid_len == 0 {
        return Err(windows_step_error("GetLengthSid"));
    }
    // SAFETY: The SID pointer addresses `sid_len` readable bytes owned by token_information.
    let sid_bytes =
        unsafe { std::slice::from_raw_parts(token_user.User.Sid.cast::<u8>(), sid_len) };
    Ok(OwnedSid(sid_bytes.to_vec()))
}

/// Reports whether `path` is owned by the current process user's SID.
pub(super) fn is_owned_by_current_user(path: &Path) -> std::io::Result<bool> {
    let current = current_user_sid()?;
    let wide = wide_path(path);
    let mut owner_sid: PSID = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `wide` is a NUL-terminated path and the output pointers are valid locals. Only the
    // owner SID and descriptor are requested; the returned descriptor is freed with LocalFree.
    let status = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner_sid,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(windows_status_error("GetNamedSecurityInfoW", status));
    }
    let owned = !owner_sid.is_null()
        // SAFETY: Both SIDs are valid and live for the duration of the comparison.
        && unsafe { EqualSid(owner_sid, current.as_psid()) } != 0;
    if !descriptor.is_null() {
        // SAFETY: GetNamedSecurityInfoW allocated the descriptor with LocalAlloc ownership.
        unsafe {
            LocalFree(descriptor);
        }
    }
    Ok(owned)
}

/// Replaces inherited Windows permissions with one protected current-user-only DACL and makes
/// the current process user the owner. Elevated processes can otherwise create objects owned by
/// the Administrators group, which the strict owner check would reject.
pub(super) fn restrict_to_current_user(
    path: &Path,
    target: AccessControlTarget,
) -> std::io::Result<()> {
    let current = current_user_sid()?;
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: GENERIC_ALL,
        grfAccessMode: SET_ACCESS,
        grfInheritance: match target {
            AccessControlTarget::Directory => SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            AccessControlTarget::File => 0,
        },
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: current.as_psid().cast::<u16>(),
        },
    };
    let mut acl = null_mut();
    // SAFETY: `entry` and `acl` outlive the call; OldAcl is null because this DACL is built from
    // one explicit entry rather than merged with an existing ACL.
    let status = unsafe {
        SetEntriesInAclW(/*cCountOfExplicitEntries*/ 1, &entry, null(), &mut acl)
    };
    if status != ERROR_SUCCESS {
        return Err(windows_status_error("SetEntriesInAclW", status));
    }
    let acl = OwnedAcl(acl);
    let mut wide = wide_path(path);
    // SAFETY: `wide` is a NUL-terminated Win32 path, `current` lives for the call, `acl.0` is
    // the ACL SetEntriesInAclW allocated, and group/SACL pointers are null because this call
    // sets the owner and replaces the DACL.
    let status = unsafe {
        SetNamedSecurityInfoW(
            wide.as_mut_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            current.as_psid(),
            null_mut(),
            acl.0,
            null(),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(windows_status_error("SetNamedSecurityInfoW", status));
    }
    Ok(())
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn windows_step_error(step: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::Error::last_os_error().kind(),
        format!("{step}: {}", std::io::Error::last_os_error()),
    )
}

fn windows_status_error(step: &str, status: u32) -> std::io::Error {
    let source = std::io::Error::from_raw_os_error(status as i32);
    std::io::Error::new(source.kind(), format!("{step}: {source}"))
}

/// Test helper: reports whether `path`'s DACL has exactly one access-allowed ACE owned by the
/// current process user, which is the owner-only shape created by
/// [`restrict_to_current_user`].
#[cfg(test)]
pub(super) fn is_restricted_to_current_user(path: &Path) -> std::io::Result<bool> {
    let current = current_user_sid()?;
    let wide = wide_path(path);
    let mut dacl: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `wide` is a NUL-terminated path and the DACL/descriptor out-parameters are valid.
    let status = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(windows_status_error("GetNamedSecurityInfoW", status));
    }
    let mut restricted = false;
    if !dacl.is_null() {
        // SAFETY: GetNamedSecurityInfoW returned a valid DACL pointer in `descriptor`.
        let acl = unsafe { &*dacl };
        if acl.AceCount >= 1 {
            let mut all_current_user = true;
            for index in 0..u32::from(acl.AceCount) {
                let mut ace: *mut c_void = null_mut();
                // SAFETY: The index is inside the DACL's ACE count and `ace` is a valid pointer.
                if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
                    all_current_user = false;
                    break;
                }
                // SAFETY: GetAce returned a pointer to a valid ACE in the DACL.
                let header = unsafe { &*(ace.cast::<ACE_HEADER>()) };
                // ACCESS_ALLOWED_ACE_TYPE is 0; deny and other ACE kinds do not grant access.
                if header.AceType != 0 {
                    all_current_user = false;
                    break;
                }
                // SAFETY: GetAce returned a pointer to a valid ACE in the DACL.
                let allowed = unsafe { &*(ace.cast::<ACCESS_ALLOWED_ACE>()) };
                // SAFETY: SidStart is the first byte of the ACE's SID.
                let sid = std::ptr::addr_of!(allowed.SidStart)
                    .cast_mut()
                    .cast::<c_void>();
                // SAFETY: Both SIDs are valid for the comparison.
                if unsafe { EqualSid(sid, current.as_psid()) } == 0 {
                    all_current_user = false;
                }
            }
            restricted = all_current_user;
        }
    }
    if !descriptor.is_null() {
        // SAFETY: GetNamedSecurityInfoW allocated the descriptor with LocalAlloc ownership.
        unsafe {
            LocalFree(descriptor);
        }
    }
    Ok(restricted)
}
