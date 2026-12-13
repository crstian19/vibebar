pub(super) const MOUNTS: [&str; 2] = ["/", "/mnt/storage"];

pub(super) fn sample(path: &str) -> Option<String> {
    let stat = nix::sys::statvfs::statvfs(path).ok()?;
    let free_bytes = stat.blocks_available() * stat.fragment_size();
    let free_gb = free_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    Some(format!("  {free_gb:.1}GB"))
}
