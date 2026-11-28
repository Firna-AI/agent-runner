//! Read same-user Linux TCP listeners and the metadata of their owners.

mod labels;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use runner_core::RootSettings;
use runner_core::protocol::optional_reports::{ListeningPort, PortFolder};
use rustix::process::getuid;

use super::{PortScanner, Socket};

use self::labels::label;

pub(super) struct ProcPorts {
    pub(super) roots: Vec<RootSettings>,
}

impl PortScanner for ProcPorts {
    fn scan(&self) -> io::Result<Vec<(Socket, ListeningPort)>> {
        let uid = getuid().as_raw();
        let ipv4 = fs::read_to_string("/proc/net/tcp")?;
        let ipv6 = match fs::read_to_string("/proc/net/tcp6") {
            Ok(table) => table,
            Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error),
        };
        let sockets = ipv4
            .lines()
            .chain(ipv6.lines())
            .filter_map(|line| socket(line, uid))
            .collect::<Vec<_>>();
        let owners = owners(sockets.iter().map(|socket| socket.inode).collect(), uid);
        let roots = self
            .roots
            .iter()
            .filter_map(|root| Some((&root.id, root.path.canonicalize().ok()?)))
            .collect::<Vec<_>>();
        Ok(sockets
            .into_iter()
            .map(|socket| {
                let folder = owners.get(&socket.inode).and_then(|owner| {
                    let cwd = owner.cwd.as_ref()?;
                    let (id, relative) = roots
                        .iter()
                        .filter_map(|(id, path)| Some((*id, cwd.strip_prefix(path).ok()?)))
                        .min_by_key(|(_, relative)| relative.components().count())?;
                    Some(PortFolder {
                        root_id: id.clone(),
                        path: relative.to_str()?.to_owned(),
                    })
                });
                let name = owners
                    .get(&socket.inode)
                    .and_then(|owner| owner.label.clone());
                (
                    socket,
                    ListeningPort {
                        port: socket.port,
                        name,
                        folder,
                    },
                )
            })
            .collect())
    }
}

struct Owner {
    label: Option<String>,
    cwd: Option<PathBuf>,
}

fn owners(mut missing: BTreeSet<u64>, uid: u32) -> BTreeMap<u64, Owner> {
    let mut found = BTreeMap::new();
    let Ok(proc) = fs::read_dir("/proc") else {
        return found;
    };
    let mut processes = proc
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            (entry.metadata().ok()?.uid() == uid).then(|| (pid, entry.path()))
        })
        .collect::<Vec<_>>();
    processes.sort_by_key(|(pid, _)| *pid);
    for (_, process) in processes {
        if missing.is_empty() {
            break;
        }
        let Ok(descriptors) = fs::read_dir(process.join("fd")) else {
            continue;
        };
        let mut owned = Vec::new();
        for descriptor in descriptors.flatten() {
            if let Ok(target) = fs::read_link(descriptor.path())
                && let Some(inode) = socket_inode(&target)
                && missing.remove(&inode)
            {
                owned.push(inode);
            }
        }
        if owned.is_empty() {
            continue;
        }
        let cwd = fs::read_link(process.join("cwd")).ok();
        let label = fs::read_link(process.join("exe")).ok().and_then(|exe| {
            let arguments = fs::read(process.join("cmdline")).ok()?;
            label(&exe, &arguments)
        });
        for inode in owned {
            found.insert(
                inode,
                Owner {
                    cwd: cwd.clone(),
                    label: label.clone(),
                },
            );
        }
    }
    found
}

fn socket_inode(path: &Path) -> Option<u64> {
    path.to_str()?
        .strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

fn socket(line: &str, uid: u32) -> Option<Socket> {
    let mut fields = line.split_whitespace();
    let (host, port) = fields.nth(1)?.split_once(':')?;
    if fields.nth(1)? != "0A" || fields.nth(3)?.parse::<u32>().ok()? != uid {
        return None;
    }
    let inode = fields.nth(1)?.parse().ok()?;
    let address = address(host)?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let visible = address.is_unspecified()
        || address.is_loopback()
        || matches!(address,
        IpAddr::V6(ip) if ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback() || ip.is_unspecified()));
    (inode != 0 && port != 0 && visible).then_some(Socket {
        address,
        port,
        inode,
    })
}

fn address(host: &str) -> Option<IpAddr> {
    if !host.is_ascii() {
        return None;
    }
    match host.len() {
        8 => Some(IpAddr::V4(Ipv4Addr::from(
            u32::from_str_radix(host, 16).ok()?.to_ne_bytes(),
        ))),
        32 => {
            let mut bytes = [0; 16];
            for (index, word) in bytes.chunks_exact_mut(4).enumerate() {
                word.copy_from_slice(
                    &u32::from_str_radix(&host[index * 8..(index + 1) * 8], 16)
                        .ok()?
                        .to_ne_bytes(),
                );
            }
            Some(IpAddr::V6(Ipv6Addr::from(bytes)))
        }
        _ => None,
    }
}
