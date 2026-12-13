use sysinfo::{MemoryRefreshKind, System};

pub(super) fn sample(sys: &mut System) -> String {
    sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
    let used = sys.used_memory() as f64;
    let total = sys.total_memory().max(1) as f64;
    format!("  {:.0}%", used * 100.0 / total)
}
