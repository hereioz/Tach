use windows::core::PCWSTR;
use windows::Win32::System::Registry::*;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The returned pointer is only valid while `v` is alive.
pub fn pcw(v: &[u16]) -> PCWSTR {
    PCWSTR(v.as_ptr())
}

pub fn reg_str(root: HKEY, key: PCWSTR, name: PCWSTR) -> Option<String> {
    let mut b = [0u16; 512];
    let mut n = size_of_val(&b) as u32;
    let r = unsafe { RegGetValueW(root, key, name, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut n)) };
    let len = (n as usize / 2).saturating_sub(1).min(511);
    (r.0 == 0).then(|| String::from_utf16_lossy(&b[..len]).trim().to_string())
}

pub fn reg_u32_in(root: HKEY, key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut v = 0u32;
    let mut n = 4u32;
    let r = unsafe { RegGetValueW(root, key, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut n)) };
    (r.0 == 0).then_some(v)
}

pub fn reg_u32(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    reg_u32_in(HKEY_LOCAL_MACHINE, key, name)
}

pub const GB: f32 = 1024.0 * 1024.0 * 1024.0;

pub fn bytes(v: f32) -> String {
    if v >= 1000.0 * GB {
        format!("{:.2} TB", v / GB / 1024.0)
    } else if v >= 100.0 * GB {
        format!("{:.0} GB", v / GB)
    } else if v >= GB {
        format!("{:.1} GB", v / GB)
    } else {
        format!("{:.0} MB", v / 1024.0 / 1024.0)
    }
}

pub fn rate(v: Option<f32>) -> String {
    match v {
        None => "–".into(),
        Some(v) if v >= 1e6 => format!("{:.1} MB/s", v / 1e6),
        Some(v) => format!("{:.0} KB/s", v / 1e3),
    }
}
