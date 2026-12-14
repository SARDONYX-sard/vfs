//! Probe operations that require native Windows handles.
mod apc;
mod handles;

use crate::report;

pub(crate) fn op(cmd: &str, arg: &str, out: &mut String) -> bool {
    match cmd {
        "apclist" => apc::apc_list(arg, out),
        "dupdelete" => report(out, "dupdelete", arg, handles::dup_delete(arg)),
        "xdup" => {
            let r = handles::cross_dup(arg, out);
            report(out, "xdup", arg, r);
        }
        "adopt" => handles::adopt(out),
        _ => return false,
    }
    true
}
