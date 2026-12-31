//! Access lists that shut out every other user of a Windows computer.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
    GetTokenInformation, IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES,
    TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TokenOwner, TokenUser, WinBuiltinAdministratorsSid,
    WinCreatorOwnerRightsSid, WinLocalSystemSid,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Full access for the system (`SY`), administrators (`BA`) and the owner (`OW`), nothing for
/// anyone else and nothing inherited (`P`). `OICI` passes the same list on to files inside.
const OWNER_ONLY: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)";

/// Security attributes for objects only the current user may open.
pub(crate) struct OwnerOnly {
    descriptor: *mut core::ffi::c_void,
    attributes: SECURITY_ATTRIBUTES,
}

impl OwnerOnly {
    pub(crate) fn new() -> io::Result<Self> {
        Self::from_rules(OWNER_ONLY)
    }

    /// The opposite, for tests: a list that lets every user of the computer (`WD`) in.
    #[cfg(test)]
    pub(crate) fn open_to_everyone() -> io::Result<Self> {
        Self::from_rules("D:P(A;OICI;FA;;;WD)")
    }

    fn from_rules(rules: &str) -> io::Result<Self> {
        let rules = wide(rules.as_ref());
        let mut descriptor = ptr::null_mut();
        // SAFETY: `rules` is NUL-terminated; on success Windows allocates the descriptor, which
        // is freed exactly once in `drop`.
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rules.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        };
        if converted == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            descriptor,
            attributes: SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            },
        })
    }

    /// Valid while this value is alive.
    pub(crate) fn attributes(&self) -> *const SECURITY_ATTRIBUTES {
        &self.attributes
    }
}

impl Drop for OwnerOnly {
    fn drop(&mut self) {
        // SAFETY: the descriptor came from the conversion above and is freed only here.
        unsafe { LocalFree(self.descriptor.cast()) };
    }
}

/// A NUL-terminated UTF-16 string.
pub(crate) fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// The entry types of an access list that this module tells apart.
const ACCESS_ALLOWED: u8 = 0;
const ACCESS_DENIED: u8 = 1;

/// Whether the directory still is what [`OwnerOnly`] makes of one: it belongs to the current user
/// and its access list lets in nobody but that user, the system and administrators. Anything
/// that cannot be read counts as not being so.
pub(crate) fn is_owner_only(directory: &OsStr) -> bool {
    let Some(user) = CurrentUser::read() else {
        return false;
    };
    let directory = wide(directory);
    let mut owner: PSID = ptr::null_mut();
    let mut list: *mut ACL = ptr::null_mut();
    let mut descriptor = ptr::null_mut();
    // SAFETY: `directory` is NUL-terminated and the three pointers are valid for writes. On
    // success Windows allocates the descriptor, which is freed exactly once below.
    let read = unsafe {
        GetNamedSecurityInfoW(
            directory.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut list,
            ptr::null_mut(),
            &mut descriptor,
        )
    };
    if read != ERROR_SUCCESS {
        return false;
    }
    // A missing list lets everybody in.
    let is_owner_only = !owner.is_null()
        && user.is(owner)
        && !list.is_null()
        && grants_only_to(list, |sid| user.is(sid) || is_trusted(sid));
    // SAFETY: `owner` and `list` point into the descriptor and are not used after this; the
    // descriptor came from the call above and is freed only here.
    unsafe { LocalFree(descriptor.cast()) };
    is_owner_only
}

/// The system, administrators, and whoever owns the object (`OW` in [`OWNER_ONLY`]).
fn is_trusted(sid: PSID) -> bool {
    [
        WinLocalSystemSid,
        WinBuiltinAdministratorsSid,
        WinCreatorOwnerRightsSid,
    ]
    .into_iter()
    // SAFETY: `sid` points to a valid SID inside a descriptor the caller keeps alive.
    .any(|kind| unsafe { IsWellKnownSid(sid, kind) } != 0)
}

/// Whether every entry of `list` that grants access names somebody `allowed`. Entries of a kind
/// that [`OwnerOnly`] never writes make the list somebody else's.
fn grants_only_to(list: *const ACL, allowed: impl Fn(PSID) -> bool) -> bool {
    // SAFETY: the caller passes a list inside a descriptor that it keeps alive.
    let count = unsafe { (*list).AceCount };
    (0..u32::from(count)).all(|index| {
        let mut entry = ptr::null_mut();
        // SAFETY: `list` is valid as above and `entry` is valid for writes.
        if unsafe { GetAce(list, index, &mut entry) } == 0 {
            return false;
        }
        // SAFETY: every entry of a valid list starts with a header.
        match unsafe { (*entry.cast::<ACE_HEADER>()).AceType } {
            ACCESS_DENIED => true,
            ACCESS_ALLOWED => {
                // SAFETY: an entry of this type is an `ACCESS_ALLOWED_ACE`, whose SID starts at
                // `SidStart` and lies inside the list.
                let sid = unsafe { &raw mut (*entry.cast::<ACCESS_ALLOWED_ACE>()).SidStart };
                allowed(sid.cast())
            }
            _ => false,
        }
    })
}

/// The names Windows has for the current user.
struct CurrentUser {
    account: TokenSid,
    /// Whom Windows makes the owner of what this process creates: the account itself, or for an
    /// administrator possibly the administrators group.
    owner_of_new_objects: TokenSid,
}

impl CurrentUser {
    fn read() -> Option<Self> {
        let mut token: HANDLE = ptr::null_mut();
        // SAFETY: the pseudo handle of the current process needs no closing, and `token` is valid
        // for writes. On success the token is closed exactly once below.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        let user = TokenSid::read(token, TokenUser)
            .zip(TokenSid::read(token, TokenOwner))
            .map(|(account, owner_of_new_objects)| Self {
                account,
                owner_of_new_objects,
            });
        // SAFETY: `token` was opened above and is closed only here.
        unsafe { CloseHandle(token) };
        user
    }

    fn is(&self, sid: PSID) -> bool {
        [&self.account, &self.owner_of_new_objects]
            .into_iter()
            // SAFETY: both SIDs are valid: one lives in a buffer `self` owns, the other in a
            // descriptor the caller keeps alive.
            .any(|own| unsafe { EqualSid(own.sid(), sid) } != 0)
    }
}

/// One SID as a token reports it. The answer holds a pointer into itself, so it stays in its box.
struct TokenSid(Box<[u64; 32]>);

impl TokenSid {
    /// Reads `TOKEN_USER` or `TOKEN_OWNER`, which both start with the pointer to the SID.
    fn read(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Option<Self> {
        let mut answer = Box::new([0u64; 32]);
        let mut length = 0;
        // SAFETY: `answer` is valid for writes of the size passed and aligned for the pointer the
        // answer starts with; `length` is valid for writes.
        let read = unsafe {
            GetTokenInformation(
                token,
                class,
                answer.as_mut_ptr().cast(),
                size_of_val(&*answer) as u32,
                &mut length,
            )
        };
        (read != 0).then_some(Self(answer))
    }

    fn sid(&self) -> PSID {
        // SAFETY: a successful read left a pointer to the SID at the start of the buffer, which
        // is aligned for it.
        unsafe { self.0.as_ptr().cast::<PSID>().read() }
    }
}
