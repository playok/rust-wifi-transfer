//! Peer discovery over mDNS (primary) and UDP broadcast (fallback).
//!
//! Both mechanisms are intentionally redundant: some Wi-Fi/corporate networks
//! block multicast but allow broadcast, and vice versa.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};

use crate::config::SharedConfig;
use crate::events::{AppEvent, EventBus, PeerInfo};
use crate::identity::Identity;
use crate::proto::{SERVICE_TYPE, UDP_DISCOVERY_PORT};
use crate::util;

#[derive(Clone)]
struct Discovered {
    info: PeerInfo,
    mdns: bool,
    udp: bool,
    fullname: Option<String>,
    last_seen: Instant,
}

pub struct Discovery {
    stop: Arc<AtomicBool>,
    daemon: Option<ServiceDaemon>,
    fullname: Option<String>,
    registry: Arc<Mutex<HashMap<String, Discovered>>>,
    threads: Vec<JoinHandle<()>>,
}

impl Discovery {
    pub fn start(identity: &Identity, cfg: SharedConfig, events: EventBus) -> Result<Self> {
        let (name, port, use_mdns, use_udp) = {
            let c = cfg.read().unwrap_or_else(|e| e.into_inner());
            (
                c.device_name.clone(),
                c.port,
                c.discovery_mdns,
                c.discovery_udp,
            )
        };
        let registry: Arc<Mutex<HashMap<String, Discovered>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        let mut daemon = None;
        let mut fullname = None;

        if use_mdns {
            match start_mdns(
                identity,
                &name,
                port,
                cfg.clone(),
                events.clone(),
                registry.clone(),
                stop.clone(),
            ) {
                Ok((d, f, handle)) => {
                    daemon = Some(d);
                    fullname = Some(f);
                    threads.push(handle);
                }
                Err(e) => {
                    events.log("warn", format!("mDNS 검색을 시작하지 못했습니다: {e:#}"));
                }
            }
        }

        if use_udp {
            match start_udp(
                identity,
                &name,
                port,
                cfg.clone(),
                events.clone(),
                registry.clone(),
                stop.clone(),
            ) {
                Ok(handle) => threads.push(handle),
                Err(e) => {
                    events.log("warn", format!("UDP 검색을 시작하지 못했습니다: {e:#}"));
                }
            }
        }

        // Expiry: UDP peers disappear after ~15s without an announcement.
        {
            let registry = registry.clone();
            let stop = stop.clone();
            let events = events.clone();
            let self_id = identity.id.clone();
            threads.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_secs(3));
                    let mut remove = Vec::new();
                    {
                        let mut reg = registry.lock().unwrap_or_else(|e| e.into_inner());
                        reg.retain(|id, d| {
                            if *id == self_id {
                                return false;
                            }
                            let stale_udp =
                                d.udp && !d.mdns && d.last_seen.elapsed() > Duration::from_secs(15);
                            if stale_udp {
                                remove.push(id.clone());
                                false
                            } else {
                                true
                            }
                        });
                    }
                    for id in remove {
                        events.emit(AppEvent::PeerRemove(id));
                    }
                }
            }));
        }

        Ok(Self {
            stop,
            daemon,
            fullname,
            registry,
            threads,
        })
    }

    pub fn peers(&self) -> Vec<PeerInfo> {
        let reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        reg.values().map(|d| d.info.clone()).collect()
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let (Some(d), Some(f)) = (&self.daemon, &self.fullname) {
            let _ = d.unregister(f);
        }
        if let Some(d) = &self.daemon {
            let _ = d.shutdown();
        }
        self.daemon = None;
        for h in self.threads.drain(..) {
            let _ = h.join();
        }
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn local_ipv4() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for i in interfaces {
            if let if_addrs::IfAddr::V4(v4) = i.addr {
                if !v4.ip.is_loopback() && !v4.ip.is_unspecified() {
                    out.push(v4.ip);
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn broadcast_targets() -> Vec<Ipv4Addr> {
    let mut out = vec![Ipv4Addr::BROADCAST];
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for i in interfaces {
            if let if_addrs::IfAddr::V4(v4) = i.addr {
                if v4.ip.is_loopback() || v4.ip.is_unspecified() {
                    continue;
                }
                if let Some(b) = v4.broadcast {
                    out.push(b);
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn start_mdns(
    identity: &Identity,
    device_name: &str,
    port: u16,
    _cfg: SharedConfig,
    events: EventBus,
    registry: Arc<Mutex<HashMap<String, Discovered>>>,
    stop: Arc<AtomicBool>,
) -> Result<(ServiceDaemon, String, JoinHandle<()>)> {
    let daemon = ServiceDaemon::new().context("mDNS 데몬 생성 실패")?;
    let ips = local_ipv4();
    let ip_strings: Vec<String> = ips.iter().map(|ip| ip.to_string()).collect();
    let instance = format!("RustWiFiTransfer-{}", identity.id);
    let host = format!("rustwifitransfer-{}.local.", identity.id);
    let mut props: HashMap<String, String> = HashMap::new();
    props.insert("id".into(), identity.id.clone());
    props.insert("name".into(), device_name.to_string());
    props.insert("arch".into(), util::arch_label());
    props.insert("v".into(), crate::proto::PROTO_VERSION.to_string());

    let info = if ip_strings.is_empty() {
        ServiceInfo::new(SERVICE_TYPE, &instance, &host, (), port, props.clone())?
    } else {
        ServiceInfo::new(
            SERVICE_TYPE,
            &instance,
            &host,
            &ip_strings[..],
            port,
            props.clone(),
        )?
    };
    let fullname = info.get_fullname().to_string();
    daemon.register(info).context("mDNS 서비스 등록 실패")?;
    let rx = daemon.browse(SERVICE_TYPE).context("mDNS 검색 시작 실패")?;
    let self_id_mdns = identity.id.clone();

    let handle = std::thread::spawn(move || {
        let self_id = self_id_mdns;
        while !stop.load(Ordering::Relaxed) {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(ServiceEvent::ServiceResolved(info)) => {
                    let id = match info.get_property_val_str("id") {
                        Some(v) => v.to_string(),
                        None => continue,
                    };
                    if id == self_id {
                        continue;
                    }
                    let name = info.get_property_val_str("name").unwrap_or(&id).to_string();
                    let arch = info.get_property_val_str("arch").unwrap_or("-").to_string();
                    let port = info.get_port();
                    let addrs: Vec<SocketAddr> = info
                        .get_addresses_v4()
                        .into_iter()
                        .map(|ip| SocketAddr::new(IpAddr::V4(ip), port))
                        .collect();
                    if addrs.is_empty() {
                        continue;
                    }
                    let fullname = Some(info.get_fullname().to_string());
                    upsert(
                        &registry, &events, &id, &name, &arch, addrs, false, true, fullname,
                    );
                }
                Ok(ServiceEvent::ServiceRemoved(_ty, fullname)) => {
                    let mut removed = None;
                    {
                        let mut reg = registry.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some((id, d)) = reg
                            .iter_mut()
                            .find(|(_, d)| d.fullname.as_deref() == Some(fullname.as_str()))
                        {
                            if d.udp && d.last_seen.elapsed() < Duration::from_secs(15) {
                                // UDP still sees it; just stop advertising via mDNS.
                                d.mdns = false;
                                d.fullname = None;
                            } else {
                                removed = Some(id.clone());
                            }
                        }
                        if let Some(id) = &removed {
                            reg.remove(id);
                        }
                    }
                    if let Some(id) = removed {
                        events.emit(AppEvent::PeerRemove(id));
                    }
                }
                Ok(_) => {}
                Err(_) => {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                }
            }
        }
    });

    Ok((daemon, fullname, handle))
}

#[derive(Serialize, Deserialize)]
struct UdpMsg {
    m: String,
    k: String,
    id: String,
    name: String,
    arch: String,
    port: u16,
    v: u16,
}

fn start_udp(
    identity: &Identity,
    device_name: &str,
    port: u16,
    _cfg: SharedConfig,
    events: EventBus,
    registry: Arc<Mutex<HashMap<String, Discovered>>>,
    stop: Arc<AtomicBool>,
) -> Result<JoinHandle<()>> {
    let socket = make_udp_socket()?;
    let self_id = identity.id.clone();
    let my_name = device_name.to_string();
    let my_arch = util::arch_label();

    Ok(std::thread::spawn(move || {
        let mut last_announce = Instant::now() - Duration::from_secs(10);
        let mut last_query = Instant::now() - Duration::from_secs(10);
        let mut targets = broadcast_targets();
        let mut last_targets = Instant::now();
        let mut buf = [0u8; 4096];

        while !stop.load(Ordering::Relaxed) {
            if last_targets.elapsed() > Duration::from_secs(15) {
                targets = broadcast_targets();
                last_targets = Instant::now();
            }
            if last_announce.elapsed() > Duration::from_secs(3) {
                last_announce = Instant::now();
                let msg = UdpMsg {
                    m: "RUSTWIFI1".into(),
                    k: "announce".into(),
                    id: self_id.clone(),
                    name: my_name.clone(),
                    arch: my_arch.clone(),
                    port,
                    v: crate::proto::PROTO_VERSION,
                };
                if let Ok(raw) = serde_json::to_vec(&msg) {
                    for target in &targets {
                        let _ =
                            socket.send_to(&raw, SocketAddr::from((*target, UDP_DISCOVERY_PORT)));
                    }
                }
            }
            if last_query.elapsed() > Duration::from_secs(30) {
                last_query = Instant::now();
                let msg = UdpMsg {
                    m: "RUSTWIFI1".into(),
                    k: "query".into(),
                    id: self_id.clone(),
                    name: my_name.clone(),
                    arch: my_arch.clone(),
                    port,
                    v: crate::proto::PROTO_VERSION,
                };
                if let Ok(raw) = serde_json::to_vec(&msg) {
                    for target in &targets {
                        let _ =
                            socket.send_to(&raw, SocketAddr::from((*target, UDP_DISCOVERY_PORT)));
                    }
                }
            }

            match socket.recv_from(&mut buf) {
                Ok((n, src)) => {
                    let msg: UdpMsg = match serde_json::from_slice(&buf[..n]) {
                        Ok(m) => m,
                        Err(_) => continue,
                    };
                    if msg.m != "RUSTWIFI1" || msg.id == self_id {
                        continue;
                    }
                    if msg.v != crate::proto::PROTO_VERSION {
                        continue;
                    }
                    let addr = SocketAddr::new(src.ip(), msg.port);
                    if msg.k == "announce" {
                        upsert(
                            &registry,
                            &events,
                            &msg.id,
                            &msg.name,
                            &msg.arch,
                            vec![addr],
                            true,
                            false,
                            None,
                        );
                    } else if msg.k == "query" {
                        let reply = UdpMsg {
                            m: "RUSTWIFI1".into(),
                            k: "announce".into(),
                            id: self_id.clone(),
                            name: my_name.clone(),
                            arch: my_arch.clone(),
                            port,
                            v: crate::proto::PROTO_VERSION,
                        };
                        if let Ok(raw) = serde_json::to_vec(&reply) {
                            let _ = socket.send_to(&raw, src);
                        }
                    }
                }
                Err(e) => match e.kind() {
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {}
                    _ => std::thread::sleep(Duration::from_millis(100)),
                },
            }
        }
    }))
}

fn make_udp_socket() -> Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.set_broadcast(true)?;
    socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, UDP_DISCOVERY_PORT)).into())?;
    socket.set_read_timeout(Some(Duration::from_millis(300)))?;
    Ok(socket.into())
}

#[allow(clippy::too_many_arguments)]
fn upsert(
    registry: &Arc<Mutex<HashMap<String, Discovered>>>,
    events: &EventBus,
    id: &str,
    name: &str,
    arch: &str,
    addrs: Vec<SocketAddr>,
    udp: bool,
    mdns: bool,
    fullname: Option<String>,
) {
    let now = Instant::now();
    let to_emit;
    {
        let mut reg = registry.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = reg.get_mut(id) {
            if udp {
                // Prefer the address we actually received a broadcast from: it is
                // reachable on this subnet even on multi-homed/VPN machines.
                for a in addrs.iter().rev() {
                    existing.info.addrs.retain(|x| x != a);
                    existing.info.addrs.insert(0, *a);
                }
            } else {
                for a in addrs {
                    if !existing.info.addrs.contains(&a) {
                        existing.info.addrs.push(a);
                    }
                }
            }
            existing.info.name = name.to_string();
            existing.info.arch = arch.to_string();
            existing.info.last_seen_ms = util::now_ms();
            existing.last_seen = now;
            existing.udp |= udp;
            existing.mdns |= mdns;
            if fullname.is_some() {
                existing.fullname = fullname;
            }
            to_emit = existing.info.clone();
        } else {
            let info = PeerInfo {
                id: id.to_string(),
                name: name.to_string(),
                arch: arch.to_string(),
                addrs,
                paired: false,
                fingerprint: None,
                pk_hex: None,
                last_seen_ms: util::now_ms(),
                mdns,
                udp,
            };
            reg.insert(
                id.to_string(),
                Discovered {
                    info: info.clone(),
                    mdns,
                    udp,
                    fullname,
                    last_seen: now,
                },
            );
            to_emit = info;
        }
    }
    events.peer(&to_emit);
}

/// Enrich a discovered peer with pairing information from the config.
pub fn with_pairing(mut peer: PeerInfo, cfg: &SharedConfig) -> PeerInfo {
    let c = cfg.read().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = c.find_paired_by_id(&peer.id) {
        peer.paired = true;
        peer.pk_hex = Some(p.public_key.clone());
        if let Ok(pk) = hex::decode(&p.public_key) {
            peer.fingerprint = Some(util::fingerprint(&pk));
        }
    }
    peer
}
