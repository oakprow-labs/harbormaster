//! Holds back SIGINT and SIGTERM while their handlers are being installed. One that came
//! in between would find neither its default action nor a listener, and be lost.
#![allow(unsafe_code)]

use std::io;
use std::mem::MaybeUninit;

/// Makes the two signals wait. Threads started from this one inherit it, so it is called
/// before there are any.
pub fn block() -> io::Result<()> {
    change(libc::SIG_BLOCK)
}

/// Lets this thread take the two signals, also those that came in the meantime. The kernel
/// gives a signal for the process to any thread that takes it, so one is enough.
pub fn unblock() -> io::Result<()> {
    change(libc::SIG_UNBLOCK)
}

fn change(how: libc::c_int) -> io::Result<()> {
    let mut set = MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: `set` is valid for writes, and `sigemptyset` initialises it before anything
    // reads it. It cannot fail, nor can `sigaddset` with these two signal numbers.
    // `pthread_sigmask` only reads `set`, changes nothing but this thread's mask, and takes
    // a null pointer where the old mask is not wanted.
    let failed = unsafe {
        libc::sigemptyset(set.as_mut_ptr());
        libc::sigaddset(set.as_mut_ptr(), libc::SIGINT);
        libc::sigaddset(set.as_mut_ptr(), libc::SIGTERM);
        libc::pthread_sigmask(how, set.as_ptr(), std::ptr::null_mut())
    };
    match failed {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code)),
    }
}
