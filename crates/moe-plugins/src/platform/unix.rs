use std::process::{Child, Command};

pub fn configure_command(_cmd: &mut Command) {}

pub struct ProcessGroup;

impl ProcessGroup {
    pub fn attach(_child: &Child) -> Self {
        Self
    }

    pub fn kill_tree(&self, child: &mut Child) {
        let _ = child.kill();
    }
}

#[cfg(test)]
pub fn link_dir(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(src, dst)
}
