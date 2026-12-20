use std::{
    ffi::c_void,
    fs,
    io::{self, Write},
    mem::size_of,
    net::{Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
    ptr, slice,
};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::{
    Foundation::{LocalFree, ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, NO_ERROR},
    NetworkManagement::{
        IpHelper::{
            GetAdaptersAddresses, GetIfEntry2, GAA_FLAG_INCLUDE_ALL_INTERFACES,
            GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
            IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IP_ADAPTER_ADDRESSES_LH,
            IP_ADAPTER_UNICAST_ADDRESS_LH, MIB_IF_ROW2,
        },
        Ndis::IfOperStatusUp,
    },
    Networking::WinSock::{
        IpDadStatePreferred, AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6,
    },
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
};
use winreg::{
    enums::{HKEY_CURRENT_USER, KEY_SET_VALUE},
    RegKey,
};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

const STARTUP_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_ENTRY: &str = "EZConnect";

#[derive(Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl Credentials {
    pub fn is_complete(&self) -> bool {
        !self.username.trim().is_empty() && !self.password.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Carrier {
    #[default]
    Liantong,
    Cmcc,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub remember: bool,
    pub monitor: bool,
    pub carrier: Carrier,
    pub credentials: Option<Credentials>,
    pub reminder: crate::reminder::Reminder,
}

pub fn autostart_enabled() -> io::Result<bool> {
    let current_user = RegKey::predef(HKEY_CURRENT_USER);
    match current_user
        .open_subkey(STARTUP_KEY)
        .and_then(|key| key.get_value::<std::ffi::OsString, _>(STARTUP_ENTRY))
    {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn set_autostart(enabled: bool) -> io::Result<()> {
    let current_user = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let (key, _) = current_user.create_subkey(STARTUP_KEY)?;
        let exe = std::env::current_exe()?;
        let mut command = std::ffi::OsString::from("\"");
        command.push(exe);
        command.push("\" --autostart");
        return key.set_value(STARTUP_ENTRY, &command);
    }

    match current_user
        .open_subkey_with_flags(STARTUP_KEY, KEY_SET_VALUE)
        .and_then(|key| key.delete_value(STARTUP_ENTRY))
    {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub fn preferences_path() -> io::Result<PathBuf> {
    std::env::var_os("APPDATA")
        .filter(|directory| !directory.is_empty())
        .map(|directory| {
            PathBuf::from(directory)
                .join("EzConnect")
                .join("settings.dat")
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "APPDATA"))
}

pub fn load(path: &Path) -> io::Result<Preferences> {
    let encrypted = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Preferences::default()),
        Err(error) => return Err(error),
    };

    let plaintext = protect(&encrypted, false)?;
    let mut preferences: Preferences =
        serde_json::from_slice(&plaintext).map_err(io::Error::other)?;
    if !preferences.remember {
        preferences.credentials = None;
    }
    Ok(preferences)
}

pub fn save(path: &Path, preferences: &Preferences) -> io::Result<()> {
    let plaintext = Zeroizing::new(serde_json::to_vec(preferences).map_err(io::Error::other)?);
    let encrypted = protect(&plaintext, true)?;
    let directory = path.parent().expect("preferences directory");
    fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&encrypted)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn protect(bytes: &[u8], encrypt: bool) -> io::Result<Zeroizing<Vec<u8>>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().map_err(io::Error::other)?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // DPAPI allocates the output with LocalAlloc and ties it to the current Windows user.
    let result = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    let copy = if output.cbData == 0 {
        Zeroizing::new(Vec::new())
    } else {
        let buffer = unsafe { slice::from_raw_parts_mut(output.pbData, output.cbData as usize) };
        let copy = Zeroizing::new(buffer.to_vec());
        buffer.zeroize();
        copy
    };
    unsafe { LocalFree(output.pbData.cast::<c_void>()) };
    Ok(copy)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Network {
    Disconnected,
    WaitingForIp,
    Ready,
}

pub fn network() -> io::Result<Network> {
    let mut size = 15_000_u32;
    let flags = GAA_FLAG_INCLUDE_ALL_INTERFACES
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER;
    loop {
        // The backing storage must be aligned for the structs Windows writes into it.
        let mut storage = vec![0_u64; (size as usize).div_ceil(size_of::<u64>())];
        let first = storage.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let result =
            unsafe { GetAdaptersAddresses(AF_UNSPEC.into(), flags, ptr::null(), first, &mut size) };
        match result {
            ERROR_BUFFER_OVERFLOW => continue,
            ERROR_NO_DATA => return Ok(Network::Disconnected),
            NO_ERROR => {}
            error => return Err(io::Error::from_raw_os_error(error as i32)),
        }

        let mut state = Network::Disconnected;
        let mut next = first;
        // The linked lists and their address buffers all live inside storage.
        while let Some(adapter) = unsafe { next.as_ref() } {
            next = adapter.Next;
            if adapter.OperStatus != IfOperStatusUp
                || !matches!(adapter.IfType, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)
            {
                continue;
            }
            let mut interface = MIB_IF_ROW2 {
                InterfaceLuid: adapter.Luid,
                ..Default::default()
            };
            let result = unsafe { GetIfEntry2(&mut interface) };
            // HardwareInterface is the low bit of InterfaceAndOperStatusFlags.
            if result != NO_ERROR || interface.InterfaceAndOperStatusFlags._bitfield & 1 == 0 {
                continue;
            }

            state = Network::WaitingForIp;
            let mut address = adapter.FirstUnicastAddress;
            while let Some(entry) = unsafe { address.as_ref() } {
                if entry.DadState == IpDadStatePreferred && usable_ip(entry) {
                    return Ok(Network::Ready);
                }
                address = entry.Next;
            }
        }
        return Ok(state);
    }
}

fn usable_ip(entry: &IP_ADAPTER_UNICAST_ADDRESS_LH) -> bool {
    let address = entry.Address;
    let Some(socket) = (unsafe { address.lpSockaddr.as_ref() }) else {
        return false;
    };
    // Winsock stores both kinds of addresses in network byte order.
    match socket.sa_family {
        AF_INET if address.iSockaddrLength as usize >= size_of::<SOCKADDR_IN>() => {
            let address = unsafe { &*address.lpSockaddr.cast::<SOCKADDR_IN>() };
            let ip = Ipv4Addr::from(unsafe { address.sin_addr.S_un.S_addr }.to_ne_bytes());
            !(ip.is_unspecified() || ip.is_loopback() || ip.is_link_local() || ip.is_multicast())
        }
        AF_INET6 if address.iSockaddrLength as usize >= size_of::<SOCKADDR_IN6>() => {
            let address = unsafe { &*address.lpSockaddr.cast::<SOCKADDR_IN6>() };
            let ip = Ipv6Addr::from(unsafe { address.sin6_addr.u.Byte });
            !(ip.is_unspecified()
                || ip.is_loopback()
                || ip.is_unicast_link_local()
                || ip.is_multicast())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembered_credentials_survive_restart_and_can_be_forgotten() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("EzConnect").join("settings.dat");
        let mut settings = Preferences {
            remember: true,
            monitor: true,
            carrier: Carrier::Liantong,
            reminder: crate::reminder::Reminder {
                enabled: true,
                mode: crate::reminder::Mode::Capsule,
                ..Default::default()
            },
            credentials: Some(Credentials {
                username: "测试账号-031".into(),
                password: "fixture!Password-031".into(),
            }),
        };

        save(&path, &settings)?;
        let on_disk = fs::read(&path)?;
        let restored = load(&path)?;
        assert_eq!(restored.reminder, settings.reminder);
        let credentials = restored.credentials.unwrap();
        for value in [&credentials.username, &credentials.password] {
            assert!(!on_disk
                .windows(value.len())
                .any(|part| part == value.as_bytes()));
        }
        assert_eq!(credentials.username, "测试账号-031");
        assert_eq!(credentials.password, "fixture!Password-031");
        assert!(restored.monitor && restored.remember);

        settings.remember = false;
        settings.credentials = None;
        save(&path, &settings)?;
        let decrypted: Preferences = serde_json::from_slice(&protect(&fs::read(&path)?, false)?)?;
        assert!(decrypted.credentials.is_none());
        assert!(!decrypted.remember && decrypted.monitor);
        Ok(())
    }

    #[test]
    fn settings_without_carrier_default_to_liantong() {
        let stored: Preferences =
            serde_json::from_str(r#"{"remember":false,"monitor":false}"#).expect("parse");
        assert_eq!(stored.carrier, Carrier::Liantong);
        assert_eq!(stored.reminder, crate::reminder::Reminder::default());
    }
}
