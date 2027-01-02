//! How busy a worker's PC is. The hub only shows it to people; the worker itself starts nothing while
//! memory or the graphics card is too busy.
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
    pub fn memory_percent(&self) -> Option<u8> {
        let [used, all] = self.memory.filter(|m| m[1] > 0)?;
        Some((u64::from(used) * 100 / u64::from(all)).min(100) as u8)
    }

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
    fn memory_in_percent() {
        let of = |memory| Usage {
            memory,
            ..Usage::default()
        };
        assert_eq!(of(Some([49_152, 65_536])).memory_percent(), Some(75));
        assert_eq!(of(Some([1, 0])).memory_percent(), None);
        assert_eq!(of(None).memory_percent(), None);
    }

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
