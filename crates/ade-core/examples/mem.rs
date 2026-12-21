use ade_core::{Command, CpuPainter, Damage, DisplayList, FontFamily, Rgba, TextAlign, Weight};
use std::path::PathBuf;

#[repr(C)]
struct ProcessMemoryCountersEx {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[link(name = "psapi")]
unsafe extern "system" {
    fn GetProcessMemoryInfo(
        process: *mut core::ffi::c_void,
        counters: *mut ProcessMemoryCountersEx,
        size: u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut core::ffi::c_void;
}

fn private_bytes() -> usize {
    let mut counters = ProcessMemoryCountersEx {
        cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
        private_usage: 0,
    };
    // Windows GetProcessMemoryInfo exposes PROCESS_MEMORY_COUNTERS_EX.PrivateUsage.
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
        )
    };
    assert_ne!(ok, 0, "GetProcessMemoryInfo failed");
    counters.private_usage
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dpi = args
        .next()
        .and_then(|x| x.parse::<f32>().ok())
        .unwrap_or(1.);
    let scenario = args.next();
    let logical_w = 1600u32;
    let logical_h = 960u32;
    let mut list = DisplayList {
        background: Rgba::rgb(18, 23, 26),
        ..Default::default()
    };
    list.push(Command::Text {
        x: 40.,
        y: 60.,
        text: match scenario.as_deref() {
            Some("emoji") => "Miny memory sample 😀".into(),
            Some("cjk") => "Miny memory sample 漢".into(),
            _ => "Miny memory sample ⎿ ✻ ⏺ ● ⑂".into(),
        },
        color: Rgba::rgb(240, 240, 240),
        size: 22.,
        font: FontFamily::Mono,
        weight: Weight::Regular,
        align: TextAlign::Left,
        max_width: None,
        ellipsis: false,
    });
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let mut painter = CpuPainter::new(
        (logical_w as f32 * dpi) as u32,
        (logical_h as f32 * dpi) as u32,
        dpi,
        root,
    );
    painter.render(&list, &Damage::full(logical_w as f32, logical_h as f32));
    let measured = private_bytes();
    println!(
        "dpi={dpi:.0}x PrivateMemorySize64={:.2} MiB ({measured} bytes)",
        measured as f64 / 1_048_576.
    );
}
