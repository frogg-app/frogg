//! How busy a worker's PC is, as it tells the hub. Shown to people only; nothing is decided by it.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Percent, like `gpu`.
    pub cpu: u8,
    /// Its busiest graphics engine, as Task Manager shows it. None without one that can be measured.
    pub gpu: Option<u8>,
    /// Used and all, in MB.
    pub memory: Option<[u32; 2]>,
    /// The drive that holds the sandbox's files. Used and all, in MB.
    pub disk: Option<[u32; 2]>,
}

impl Usage {
    /// From a worker, which may send anything.
    pub fn read(data: &[u8]) -> Option<Self> {
        let mut u: Self = serde_json::from_slice(data).ok()?;
        u.cpu = u.cpu.min(100);
        u.gpu = u.gpu.map(|g| g.min(100));
        let sane = |m: &[u32; 2]| m[1] > 0 && m[0] <= m[1];
        u.memory = u.memory.filter(sane);
        u.disk = u.disk.filter(sane);
        Some(u)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonsense_is_dropped() {
        assert_eq!(Usage::read(b"x"), None);
        assert_eq!(Usage::read(br#"{"cpu":900}"#), None);
        let u = Usage::read(br#"{"cpu":120,"gpu":200,"memory":[5,4],"disk":[0,0]}"#).unwrap();
        let most = Usage {
            cpu: 100,
            gpu: Some(100),
            ..Usage::default()
        };
        assert_eq!(u, most);
    }
}
