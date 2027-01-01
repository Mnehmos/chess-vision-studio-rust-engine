//! Asks Linux to back a large table with 2 MB pages, which saves most of the address lookups
//! that random reads of it would need. Does nothing elsewhere, or when the system refuses.

/// For memory that is allocated but not written yet.
pub(crate) fn advise<T>(start: *const T, len: usize) {
    #[cfg(target_os = "linux")]
    {
        const PAGE: usize = 4096;
        const MADV_HUGEPAGE: i32 = 14;
        extern "C" {
            fn madvise(addr: *mut std::ffi::c_void, length: usize, advice: i32) -> i32;
        }
        let from = (start as usize).next_multiple_of(PAGE);
        let to = (start as usize + len * std::mem::size_of::<T>()) / PAGE * PAGE;
        if to > from + (2 << 20) {
            // SAFETY: the pages lie inside the caller's allocation, and the advice does not
            // change their contents.
            unsafe { madvise(from as *mut _, to - from, MADV_HUGEPAGE) };
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (start, len);
}
