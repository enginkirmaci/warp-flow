//! Build facts for the family's About screen and the Windows resource block;
//! both come from the shared kit. The icon path is relative to this app's
//! manifest directory.

fn main() {
    warpui_kit_build::emit(
        warpui_kit_build::AppInfo::new(
            "Warp Flow",
            "Workflow engine for the warp-suite",
            "warp-flow.exe",
        )
        .with_icon("packaging/windows/warp-flow.ico"),
    );
}
