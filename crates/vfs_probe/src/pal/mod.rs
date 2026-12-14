#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::op;

#[cfg(not(windows))]
pub(crate) fn op(_: &str, _: &str, _: &mut String) -> bool {
    false
}
