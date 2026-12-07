//! Flag parsing as discord.mjs does it: the first `--flag value` is taken out of the args.

/// `--flag value` out of `args`, first occurrence.
pub fn take_flag(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    let v = args.get(i + 1).cloned();
    args.drain(i..(i + 2).min(args.len()));
    v
}

pub fn take_all(args: &mut Vec<String>, flag: &str) -> Vec<String> {
    let mut out = Vec::new();
    while args.iter().any(|a| a == flag) {
        if let Some(v) = take_flag(args, flag) {
            out.push(v);
        }
    }
    out
}

pub fn take_switch(args: &mut Vec<String>, flag: &str) -> bool {
    match args.iter().position(|a| a == flag) {
        Some(i) => {
            args.remove(i);
            true
        }
        None => false,
    }
}
