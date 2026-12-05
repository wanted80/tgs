//! Native window entry point for tgs.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

fn main() -> eframe::Result {
    tgs_desktop::run()
}
