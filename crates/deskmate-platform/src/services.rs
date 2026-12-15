//! Services set to start automatically (read only).

use deskmate_core::startup::AutoService;
use windows::Win32::System::Services::{
    CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW,
    OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfig2W, QueryServiceConfigW,
    SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_AUTO_START,
    SERVICE_CONFIG, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_CONFIG_DESCRIPTION,
    SERVICE_DELAYED_AUTO_START_INFO, SERVICE_DESCRIPTIONW, SERVICE_QUERY_CONFIG, SERVICE_STATE_ALL,
    SERVICE_WIN32,
};
use windows::core::{PCWSTR, PWSTR};

/// Closes a service handle when dropped.
struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a handle we opened, closed once.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

fn text(p: PWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: Windows filled `p` with a terminated string inside our buffer.
    unsafe { p.to_string() }.ok().filter(|s| !s.is_empty())
}

/// Reads a `QueryServiceConfig2W` block into an 8-byte aligned buffer.
fn config2(service: SC_HANDLE, level: SERVICE_CONFIG) -> Option<Vec<u64>> {
    let mut needed = 0u32;
    // SAFETY: the first call sizes the buffer, the second fills it.
    unsafe {
        let _ = QueryServiceConfig2W(service, level, None, &mut needed);
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len() * 8);
        QueryServiceConfig2W(service, level, Some(bytes), &mut needed).ok()?;
        Some(buf)
    }
}

/// Services whose start type is Automatic (with or without delayed start).
pub fn auto_services() -> Vec<AutoService> {
    let mut services = Vec::new();
    // SAFETY: the service list is read into an aligned buffer sized by the
    // first call; each entry's strings point inside it. Handles are closed by
    // `Handle`.
    unsafe {
        let Ok(manager) =
            OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ENUMERATE_SERVICE)
        else {
            return services;
        };
        let manager = Handle(manager);
        let (mut needed, mut count, mut resume) = (0u32, 0u32, 0u32);
        let _ = EnumServicesStatusExW(
            manager.0,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_STATE_ALL,
            None,
            &mut needed,
            &mut count,
            Some(&mut resume),
            PCWSTR::null(),
        );
        if needed == 0 {
            return services;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8) + 1];
        let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len() * 8);
        resume = 0;
        if EnumServicesStatusExW(
            manager.0,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_STATE_ALL,
            Some(bytes),
            &mut needed,
            &mut count,
            Some(&mut resume),
            PCWSTR::null(),
        )
        .is_err()
        {
            return services;
        }
        let entries = std::slice::from_raw_parts(
            buf.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(),
            count as usize,
        );
        for entry in entries {
            let Some(name) = text(entry.lpServiceName) else {
                continue;
            };
            let Ok(service) = OpenServiceW(
                manager.0,
                PCWSTR(entry.lpServiceName.0),
                SERVICE_QUERY_CONFIG,
            ) else {
                continue;
            };
            let service = Handle(service);
            let mut size = 0u32;
            let _ = QueryServiceConfigW(service.0, None, 0, &mut size);
            if size == 0 {
                continue;
            }
            let mut config = vec![0u64; (size as usize).div_ceil(8)];
            let config_ptr = config.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
            if QueryServiceConfigW(service.0, Some(config_ptr), size, &mut size).is_err() {
                continue;
            }
            let config = &*config_ptr;
            if config.dwStartType != SERVICE_AUTO_START {
                continue;
            }
            let delayed =
                config2(service.0, SERVICE_CONFIG_DELAYED_AUTO_START_INFO).is_some_and(|b| {
                    (*b.as_ptr().cast::<SERVICE_DELAYED_AUTO_START_INFO>())
                        .fDelayedAutostart
                        .as_bool()
                });
            let description = config2(service.0, SERVICE_CONFIG_DESCRIPTION)
                .and_then(|b| text((*b.as_ptr().cast::<SERVICE_DESCRIPTIONW>()).lpDescription))
                .filter(|d| !d.starts_with('@'));
            services.push(AutoService {
                display_name: text(entry.lpDisplayName).unwrap_or_else(|| name.clone()),
                name,
                image_path: text(config.lpBinaryPathName),
                delayed,
                description,
            });
        }
    }
    services
}

#[cfg(test)]
mod tests {
    #[test]
    fn lists_automatic_services() {
        for s in super::auto_services() {
            assert!(!s.name.is_empty());
        }
    }
}
