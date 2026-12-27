// Created by NMKato Solutions
//! Ein begrenzter Hauptgeräte-Supervisor; jeder Peer besitzt eigene Sequenz, Lease und Abbruchgeneration.
use super::super::{self as legacy, lan};
use super::*;
use crate::mesh_live_supervisor_qa::{
    acknowledge_server_heartbeat_after_recheck, binding_material, client_session_init,
    heartbeat_client, new_nonce, read_cert, server_session_init, strict_client_config,
    strict_server_config, verify_heartbeat_frame, verify_live_tailnet, write_cert, ClockGapMonitor,
    LiveTlsLease, FRAME_TIMEOUT, HB_TAG, HEARTBEAT_INTERVAL, HEARTBEAT_LEN, TLS_PEER_DNS_NAME,
    TLS_TIMEOUT,
};
use crate::{
    mesh_admission::{self, NativeAdmission},
    mesh_tls::DeviceTlsIdentity,
};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
    time::{sleep, timeout},
};
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};

#[path = "account_listener_recovery.rs"]
mod listener_recovery;

#[derive(Clone, PartialEq, Eq)]
enum RouteKind {
    Lan(lan::LanInterface),
    Tailnet,
}
#[derive(Clone, PartialEq, Eq)]
struct Route {
    local: Ipv4Addr,
    peer: Ipv4Addr,
    kind: RouteKind,
}

async fn fresh(intent: &ConnectionIntent, peer: Option<&PeerIntent>) -> Result<(), String> {
    let config = crate::mesh_account_control::verified_configuration().await?;
    if !intent.same_binding(&binding(&config)?) {
        return Err("MESH_ACCOUNT_REVISION_CHANGED".into());
    }
    if let Some(peer) = peer {
        let device = target(
            &config,
            &peer.peer_device_id,
            &peer.peer_fingerprint,
            intent.account_revision,
        )?;
        if device.public_key != peer.peer_public_key {
            return Err("MESH_ACCOUNT_PEER_CHANGED".into());
        }
    }
    Ok(())
}
async fn route_live(route: &Route) -> Result<(), String> {
    match &route.kind {
        RouteKind::Lan(expected) => {
            if !lan::same_private_link(route.local, route.peer)
                || lan::local_interface().await? != *expected
            {
                return Err("MESH_ACCOUNT_LAN_UNAVAILABLE".into());
            }
            Ok(())
        }
        RouteKind::Tailnet => verify_live_tailnet(route.local, route.peer).await,
    }
}
fn current(owner: u64, peer_generation: u64, peer_id: &str) -> bool {
    state()
        .lock()
        .is_ok_and(|value| peer_current(&value, owner, peer_id, peer_generation))
}
fn owner_current(owner: u64) -> bool {
    state()
        .lock()
        .is_ok_and(|value| value.owner_generation == owner && value.intent.is_some())
}
fn transient(error: &str) -> bool {
    legacy::retryable(error)
        || matches!(
            error,
            "MESH_ACCOUNT_LAN_UNAVAILABLE"
                | "MESH_ACCOUNT_NETWORK_UNAVAILABLE"
                | "MESH_ACCOUNT_UNAVAILABLE"
                | "MESH_ACCOUNT_AUTHORITY_UNAVAILABLE"
        )
}
fn ensure_admission(
    intent: &ConnectionIntent,
    peer: &PeerIntent,
    admitted: &NativeAdmission,
) -> Result<(), String> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    if admitted.owner_uid != intent.owner_id
        || admitted.approved_peer.public_key != peer.peer_public_key
        || admitted.approved_peer.fingerprint != peer.peer_fingerprint
        || URL_SAFE_NO_PAD.encode(admitted.local_signing.verifying_key().as_bytes())
            != intent.local_public_key
    {
        return Err("MESH_ACCOUNT_PEER_CHANGED".into());
    }
    Ok(())
}
// An old session may still be closing when the server accepts a renewal.
// Treat only failed I/O and timeouts as a lost route, never malformed certificates.
fn client_certificate_error(error: String) -> String {
    match error.as_str() {
        "MESH_STAGE4W_CERT_IO" | "MESH_STAGE4W_CERT_TIMEOUT" => "MESH_CONNECTION_NO_PEER".into(),
        _ => error,
    }
}

async fn open_client(
    route: &Route,
    admitted: &NativeAdmission,
) -> Result<TlsStream<TcpStream>, String> {
    route_live(route).await?;
    let identity = DeviceTlsIdentity::from_signing_key(&admitted.local_signing)
        .map_err(|_| "MESH_CONNECTION_LOCAL_IDENTITY_UNAVAILABLE")?;
    let socket = TcpSocket::new_v4().map_err(|_| "MESH_ACCOUNT_NETWORK_UNAVAILABLE")?;
    socket
        .bind(SocketAddr::V4(SocketAddrV4::new(route.local, 0)))
        .map_err(|_| "MESH_ACCOUNT_NETWORK_UNAVAILABLE")?;
    let mut socket = timeout(
        Duration::from_secs(3),
        socket.connect(SocketAddr::V4(SocketAddrV4::new(route.peer, legacy::PORT))),
    )
    .await
    .map_err(|_| "MESH_CONNECTION_NO_PEER")?
    .map_err(|_| "MESH_CONNECTION_NO_PEER")?;
    if socket.local_addr().map(|value| value.ip()).ok() != Some(IpAddr::V4(route.local))
        || socket.peer_addr().map(|value| value.ip()).ok() != Some(IpAddr::V4(route.peer))
    {
        return Err("MESH_CONNECTION_ADDRESS_DENIED".into());
    }
    let certificate = timeout(Duration::from_secs(5), async {
        write_cert(&mut socket, identity.certificate_der()).await?;
        read_cert(&mut socket).await
    })
    .await
    .map_err(|_| "MESH_CONNECTION_NO_PEER")?
    .map_err(client_certificate_error)?;
    let config = strict_client_config(&identity, &admitted.approved_peer, &certificate)
        .map_err(|_| "MESH_CONNECTION_PEER_PIN_MISMATCH")?;
    let name = rustls::pki_types::ServerName::try_from(TLS_PEER_DNS_NAME)
        .map_err(|_| "MESH_CONNECTION_TLS_DENIED")?;
    let tls = timeout(
        TLS_TIMEOUT,
        TlsConnector::from(Arc::new(config)).connect(name, socket),
    )
    .await
    .map_err(|_| "MESH_CONNECTION_NO_PEER")?
    .map_err(|_| "MESH_CONNECTION_TLS_DENIED")?;
    if tls.get_ref().1.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3) {
        return Err("MESH_CONNECTION_TLS_DENIED".into());
    }
    Ok(TlsStream::Client(tls))
}

async fn server_heartbeat(
    tls: &mut TlsStream<TcpStream>,
    sequence: u64,
    session: &[u8; 32],
    intent: &ConnectionIntent,
    peer: &PeerIntent,
    admitted: &NativeAdmission,
) -> Result<(), String> {
    timeout(FRAME_TIMEOUT, async {
        let mut request = [0u8; HEARTBEAT_LEN];
        tls.read_exact(&mut request)
            .await
            .map_err(|_| "MESH_STAGE4AB2_HEARTBEAT_IO".to_string())?;
        verify_heartbeat_frame(&request, HB_TAG, sequence, session)
            .map_err(|_| "MESH_STAGE4AB2_HEARTBEAT_DENIED".to_string())?;
        // Auch die Hauptgeräte-Revision muss unmittelbar vor dem ACK noch gelten.
        fresh(intent, Some(peer)).await?;
        let authority = mesh_admission::recheck_after_probe(admitted, &peer.peer_fingerprint).await;
        acknowledge_server_heartbeat_after_recheck(tls, sequence, session, authority)
            .await
            .map_err(str::to_string)
    })
    .await
    .map_err(|_| "MESH_STAGE4AB2_HEARTBEAT_TIMEOUT".to_string())?
}
async fn connected(
    owner: u64,
    generation: u64,
    intent: &ConnectionIntent,
    peer: &PeerIntent,
    route: Route,
    admitted: NativeAdmission,
    mut tls: TlsStream<TcpStream>,
    role: ConnectionRole,
) -> Result<(), String> {
    if !current(owner, generation, &peer.peer_device_id) {
        return Err("MESH_ACCOUNT_OPERATION_CANCELLED".into());
    }
    let session = match role {
        ConnectionRole::Server => server_session_init(&mut tls, new_nonce()).await?,
        ConnectionRole::Client => client_session_init(&mut tls, new_nonce()).await?,
    };
    fresh(intent, Some(peer)).await?;
    mesh_admission::recheck_after_probe(&admitted, &peer.peer_fingerprint).await?;
    let (owner_key, local_key, peer_key) = binding_material(&admitted)?;
    let started = Instant::now();
    let mut lease = LiveTlsLease::after_verified_open_channel(
        owner_key, local_key, peer_key, session, started,
    )?;
    let mut clock = ClockGapMonitor::capture();
    let mut sequence = 0u64;
    while started.elapsed() < legacy::SESSION_RENEWAL {
        if !current(owner, generation, &peer.peer_device_id) {
            return Err("MESH_ACCOUNT_OPERATION_CANCELLED".into());
        }
        clock
            .check_or_invalidate(&mut lease)
            .map_err(str::to_string)?;
        if !lease.is_live(Instant::now()) {
            return Err("MESH_CONNECTION_HEARTBEAT_EXPIRED".into());
        }
        route_live(&route).await?;
        fresh(intent, Some(peer)).await?;
        mesh_admission::recheck_after_probe(&admitted, &peer.peer_fingerprint).await?;
        sequence = sequence
            .checked_add(1)
            .ok_or("MESH_CONNECTION_SEQUENCE_EXHAUSTED")?;
        match role {
            ConnectionRole::Client => heartbeat_client(&mut tls, sequence, &session).await?,
            ConnectionRole::Server => {
                server_heartbeat(&mut tls, sequence, &session, intent, peer, &admitted).await?
            }
        }
        clock
            .check_or_invalidate(&mut lease)
            .map_err(str::to_string)?;
        fresh(intent, Some(peer)).await?;
        mesh_admission::recheck_after_probe(&admitted, &peer.peer_fingerprint).await?;
        clock
            .check_or_invalidate(&mut lease)
            .map_err(str::to_string)?;
        let now = Instant::now();
        if !lease.is_live(now) {
            return Err("MESH_CONNECTION_HEARTBEAT_EXPIRED".into());
        }
        lease.verified_in_channel_heartbeat(sequence, now)?;
        let wall = legacy::now_ms()?;
        {
            let mut value = state()
                .lock()
                .map_err(|_| "MESH_ACCOUNT_STATE_UNAVAILABLE")?;
            if !peer_current(&value, owner, &peer.peer_device_id, generation) {
                return Err("MESH_ACCOUNT_OPERATION_CANCELLED".into());
            }
            let entry = value.peers.get_mut(&peer.peer_device_id).unwrap();
            entry.status.state = "connected";
            entry.status.last_heartbeat_at = Some(wall);
            entry.status.expires_at = Some(wall + legacy::PUBLIC_LEASE.as_millis() as u64);
            entry.status.error_code = None;
            entry.deadline = Some(now + legacy::PUBLIC_LEASE);
        }
        if role == ConnectionRole::Client {
            sleep(HEARTBEAT_INTERVAL).await;
        }
    }
    lease.close();
    publish_peer(
        owner,
        generation,
        &peer.peer_device_id,
        "reconnecting",
        None,
    );
    let _ = timeout(Duration::from_secs(1), tls.shutdown()).await;
    Ok(())
}

// A hint can only reorder this peer's newly discovered routes once. It never
// provides an address or proof of admission, and never survives the client task.
fn prefer_renewal_route(routes: &mut [Route], hint: Option<(Instant, Route)>) {
    if let Some((_, last)) = hint.filter(|(until, _)| Instant::now() < *until) {
        if let Some(index) = routes.iter().position(|route| *route == last) {
            routes[..=index].rotate_right(1);
        }
    }
}

async fn client_cycle(
    owner: u64,
    generation: u64,
    intent: &ConnectionIntent,
    peer: &PeerIntent,
    hint: Option<(Instant, Route)>,
) -> Result<Route, String> {
    fresh(intent, Some(peer)).await?;
    let admitted = legacy::authorize_peer(&peer.peer_fingerprint).await?;
    ensure_admission(intent, peer, &admitted)?;
    publish_peer(owner, generation, &peer.peer_device_id, "discovering", None);
    let mut routes = Vec::new();
    if let Ok(local) = lan::local_interface().await {
        if let Ok(peers) = lan::resolve_peer(&local, &peer.peer_fingerprint).await {
            routes.extend(peers.into_iter().map(|remote| Route {
                local: local.address,
                peer: remote,
                kind: RouteKind::Lan(local.clone()),
            }));
        }
    }
    // Optionaler bestehender privater Overlaypfad, kein notwendiges VPN-Setup.
    if let Ok(tailnet) = legacy::discover().await {
        routes.extend(tailnet.peers.into_iter().map(|remote| Route {
            local: tailnet.local,
            peer: remote,
            kind: RouteKind::Tailnet,
        }));
    }
    if routes.is_empty() {
        return Err("MESH_ACCOUNT_NETWORK_UNAVAILABLE".into());
    }
    prefer_renewal_route(&mut routes, hint);
    for route in routes {
        if !current(owner, generation, &peer.peer_device_id) {
            return Err("MESH_ACCOUNT_OPERATION_CANCELLED".into());
        }
        fresh(intent, Some(peer)).await?;
        mesh_admission::recheck_after_probe(&admitted, &peer.peer_fingerprint).await?;
        publish_peer(owner, generation, &peer.peer_device_id, "connecting", None);
        match open_client(&route, &admitted).await {
            Ok(tls) => {
                connected(
                    owner,
                    generation,
                    intent,
                    peer,
                    route.clone(),
                    admitted,
                    tls,
                    ConnectionRole::Client,
                )
                .await?;
                return Ok(route);
            }
            Err(error)
                if transient(&error)
                    || matches!(
                        error.as_str(),
                        "MESH_CONNECTION_PEER_PIN_MISMATCH" | "MESH_CONNECTION_TLS_DENIED"
                    ) => {}
            Err(error) => return Err(error),
        }
    }
    Err("MESH_CONNECTION_NO_PEER".into())
}
pub(super) async fn client_loop(
    owner: u64,
    generation: u64,
    intent: ConnectionIntent,
    peer: PeerIntent,
) {
    let mut attempt = 0u32;
    let mut hint = None;
    while current(owner, generation, &peer.peer_device_id) {
        match client_cycle(owner, generation, &intent, &peer, hint.take()).await {
            Ok(route) => {
                attempt = 0;
                hint = Some((Instant::now() + Duration::from_secs(20), route));
            }
            Err(error) if transient(&error) => {
                publish_peer(
                    owner,
                    generation,
                    &peer.peer_device_id,
                    "reconnecting",
                    Some(&error),
                );
                sleep(Duration::from_secs(
                    2u64.saturating_pow(attempt.min(3) + 1).min(16),
                ))
                .await;
                attempt = attempt.saturating_add(1);
            }
            Err(error) => {
                terminal_peer_failure(owner, generation, &peer.peer_device_id, &error);
                return;
            }
        }
    }
}

fn active_server_peers(owner: u64) -> Result<Vec<(PeerIntent, u64)>, String> {
    let value = state()
        .lock()
        .map_err(|_| "MESH_ACCOUNT_STATE_UNAVAILABLE")?;
    if value.owner_generation != owner {
        return Err("MESH_ACCOUNT_OPERATION_CANCELLED".into());
    }
    let intent = value
        .intent
        .as_ref()
        .ok_or("MESH_ACCOUNT_OPERATION_CANCELLED")?;
    Ok(intent
        .peers
        .iter()
        .filter(|peer| peer.enabled)
        .filter_map(|peer| {
            let runtime = value.peers.get(&peer.peer_device_id)?;
            if runtime
                .task
                .as_ref()
                .is_some_and(|task| !task.is_finished())
            {
                return None;
            }
            Some((peer.clone(), runtime.generation))
        })
        .take(profile::MAX_PEERS)
        .collect())
}
async fn accept_peer(
    owner: u64,
    intent: &ConnectionIntent,
    mut socket: TcpStream,
    route: Route,
) -> Result<(PeerIntent, u64, NativeAdmission, TlsStream<TcpStream>), String> {
    route_live(&route).await?;
    fresh(intent, None).await?;
    if socket.local_addr().map(|value| value.ip()).ok() != Some(IpAddr::V4(route.local))
        || socket.peer_addr().map(|value| value.ip()).ok() != Some(IpAddr::V4(route.peer))
    {
        return Err("MESH_CONNECTION_ADDRESS_DENIED".into());
    }
    let certificate = timeout(Duration::from_secs(5), read_cert(&mut socket))
        .await
        .map_err(|_| "MESH_CONNECTION_TLS_DENIED")??;
    let local = crate::mesh_identity::existing_identity(&intent.owner_id)
        .map_err(|_| "MESH_ACCOUNT_LOCAL_IDENTITY_CHANGED")?;
    let identity = DeviceTlsIdentity::from_signing_key(&local)
        .map_err(|_| "MESH_ACCOUNT_LOCAL_IDENTITY_CHANGED")?;
    let mut selected = None;
    // Nur bereits tatsächlich lokal genehmigte Pins dienen dem Zertifikatsvergleich.
    for (peer, generation) in active_server_peers(owner)? {
        let Ok(pin) = crate::mesh_trust::approved_peer_for_account(
            &intent.owner_id,
            &peer.peer_fingerprint,
            &local.verifying_key(),
        ) else {
            continue;
        };
        if pin.public_key != peer.peer_public_key {
            continue;
        }
        if strict_server_config(&identity, &pin, &certificate).is_ok() {
            selected = Some((peer, generation));
            break;
        }
    }
    let (peer, generation) = selected.ok_or("MESH_CONNECTION_PEER_PIN_MISMATCH")?;
    fresh(intent, Some(&peer)).await?;
    let admitted = legacy::authorize_peer(&peer.peer_fingerprint).await?;
    ensure_admission(intent, &peer, &admitted)?;
    if !current(owner, generation, &peer.peer_device_id) {
        return Err("MESH_ACCOUNT_OPERATION_CANCELLED".into());
    }
    let identity = DeviceTlsIdentity::from_signing_key(&admitted.local_signing)
        .map_err(|_| "MESH_ACCOUNT_LOCAL_IDENTITY_CHANGED")?;
    let config = strict_server_config(&identity, &admitted.approved_peer, &certificate)
        .map_err(|_| "MESH_CONNECTION_TLS_DENIED")?;
    timeout(
        Duration::from_secs(5),
        write_cert(&mut socket, identity.certificate_der()),
    )
    .await
    .map_err(|_| "MESH_CONNECTION_TLS_DENIED")??;
    let tls = timeout(
        TLS_TIMEOUT,
        TlsAcceptor::from(Arc::new(config)).accept(socket),
    )
    .await
    .map_err(|_| "MESH_CONNECTION_TLS_DENIED")?
    .map_err(|_| "MESH_CONNECTION_TLS_DENIED")?;
    if tls.get_ref().1.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3) {
        return Err("MESH_CONNECTION_TLS_DENIED".into());
    }
    fresh(intent, Some(&peer)).await?;
    Ok((peer, generation, admitted, TlsStream::Server(tls)))
}

struct BoundListener {
    listener: TcpListener,
    local: Ipv4Addr,
    kind: RouteKind,
}
#[derive(Clone)]
struct ListenerRoute {
    local: Ipv4Addr,
    kind: RouteKind,
}
fn route_binding(local: Ipv4Addr, kind: &RouteKind) -> listener_recovery::ListenerBinding {
    let (kind, interface_name) = match kind {
        RouteKind::Lan(interface) => (
            listener_recovery::ListenerKind::Lan,
            Some(interface.name.clone()),
        ),
        RouteKind::Tailnet => (listener_recovery::ListenerKind::Tailnet, None),
    };
    listener_recovery::ListenerBinding {
        kind,
        local,
        interface_name,
    }
}
fn listener_binding(listener: &BoundListener) -> listener_recovery::ListenerBinding {
    route_binding(listener.local, &listener.kind)
}
type ListenerProbe<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<Vec<ListenerRoute>, String>> + Send + 'a>,
>;
async fn probe_listener_routes(
    owner: u64,
    intent: &ConnectionIntent,
) -> Result<Vec<ListenerRoute>, String> {
    // At most one bounded probe per route and tick. A failed probe is
    // unverified, not a confirmed replacement address. Once listeners exist,
    // this future is selected alongside accepts; it never owns their sockets.
    let (lan, tailnet) = tokio::join!(lan::local_interface(), legacy::discover());
    let mut routes = Vec::new();
    if let Ok(local) = lan {
        routes.push(ListenerRoute {
            local: local.address,
            kind: RouteKind::Lan(local),
        });
    }
    if let Ok(tailnet) = tailnet {
        routes.push(ListenerRoute {
            local: tailnet.local,
            kind: RouteKind::Tailnet,
        });
    }
    // Authority I/O is part of the in-flight probe, not the accept-loop
    // installation step. Its result still needs the owner-generation fence.
    fresh(intent, None).await?;
    if !owner_current(owner) {
        return Err("MESH_ACCOUNT_OPERATION_CANCELLED".into());
    }
    Ok(routes)
}
fn bind_account_listener(address: SocketAddrV4) -> std::io::Result<TcpListener> {
    // Match the pinned Tokio 1.52.3 / Mio 1.2.1 bind path without an async
    // resolver. TcpSocket is nonblocking; Windows must not enable address reuse.
    let socket = TcpSocket::new_v4()?;
    #[cfg(not(windows))]
    socket.set_reuseaddr(true)?;
    socket.bind(SocketAddr::V4(address))?;
    let backlog = if cfg!(target_os = "horizon") {
        20
    } else if cfg!(target_os = "haiku") {
        32
    } else {
        128
    };
    socket.listen(backlog)
}
async fn reconcile_listeners(
    owner: u64,
    existing: Vec<BoundListener>,
    routes: &[ListenerRoute],
) -> Result<Vec<BoundListener>, String> {
    let observed: Vec<_> = routes
        .iter()
        .map(|route| route_binding(route.local, &route.kind))
        .collect();
    if !owner_current(owner) {
        return Err("MESH_ACCOUNT_OPERATION_CANCELLED".into());
    }
    let reconciled = listener_recovery::reconcile(
        existing,
        &observed,
        |expected| {
            // Concrete SocketAddr binding is synchronous, does not resolve
            // DNS, and preserves the original Tokio listener socket options.
            let listener = routes
                .iter()
                .find(|route| route_binding(route.local, &route.kind) == expected)
                .and_then(|route| {
                    Some(BoundListener {
                        listener: bind_account_listener(SocketAddrV4::new(
                            route.local,
                            legacy::PORT,
                        ))
                        .ok()?,
                        local: route.local,
                        kind: route.kind.clone(),
                    })
                });
            std::future::ready(listener)
        },
        listener_binding,
        || owner_current(owner),
    )
    .await
    .map_err(|_| "MESH_ACCOUNT_OPERATION_CANCELLED".to_string())?;
    // No network await occurs after the completed authority probe and before
    // installation. Stop/logout can still invalidate the generation at any time.
    if !owner_current(owner) {
        return Err("MESH_ACCOUNT_OPERATION_CANCELLED".into());
    }
    Ok(reconciled)
}
fn lan_binding(listeners: &[BoundListener]) -> Option<listener_recovery::ListenerBinding> {
    listeners
        .iter()
        .find(|entry| matches!(&entry.kind, RouteKind::Lan(_)))
        .map(listener_binding)
}
fn reconcile_advertisement(
    intent: &ConnectionIntent,
    previous_lan: Option<listener_recovery::ListenerBinding>,
    listeners: &mut Vec<BoundListener>,
    bonjour: &mut Option<tokio::process::Child>,
) {
    let next_lan = lan_binding(listeners);
    if previous_lan != next_lan || next_lan.is_none() {
        // kill_on_drop belongs to the old LAN listener lifecycle.
        *bonjour = None;
    }
    if next_lan.is_some() && bonjour.is_none() {
        match lan::advertise(&intent.local_fingerprint) {
            Ok(advertisement) => *bonjour = Some(advertisement),
            Err(_) => {
                // A failed LAN advertisement cannot tear down a healthy overlay.
                listeners.retain(|entry| !matches!(&entry.kind, RouteKind::Lan(_)));
            }
        }
    }
}
async fn server_cycle(owner: u64, intent: &ConnectionIntent) -> Result<(), String> {
    if intent.local_device_id != intent.main_device_id {
        return Err("MESH_ACCOUNT_ROLE_FROM_MAIN_ONLY".into());
    }
    let initial_routes = probe_listener_routes(owner, intent).await?;
    let mut listeners = reconcile_listeners(owner, Vec::new(), &initial_routes).await?;
    // Ein Supervisor, höchstens je ein konkret gebundener LAN-/Overlaylistener;
    // keine neue Portbindung pro Teilnehmer und niemals eine Wildcardadresse.
    let mut bonjour = None;
    reconcile_advertisement(intent, None, &mut listeners, &mut bonjour);
    if listeners.is_empty() {
        return Err("MESH_ACCOUNT_NETWORK_UNAVAILABLE".into());
    }
    {
        let mut value = state()
            .lock()
            .map_err(|_| "MESH_ACCOUNT_STATE_UNAVAILABLE")?;
        if value.owner_generation != owner {
            return Err("MESH_ACCOUNT_OPERATION_CANCELLED".into());
        }
        value.server_state = "listening";
        value.error_code = None;
    }
    // Auch vorhandene Bindungen regelmäßig prüfen; ein gesunder zweiter Pfad bleibt erhalten.
    let retry_period = Duration::from_secs(10);
    let mut listener_retry =
        tokio::time::interval_at(tokio::time::Instant::now() + retry_period, retry_period);
    listener_retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut route_probe: Option<ListenerProbe<'_>> = None;
    loop {
        if !owner_current(owner) {
            return Err("MESH_ACCOUNT_OPERATION_CANCELLED".into());
        }
        let secondary = async {
            if let Some(listener) = listeners.get(1) {
                listener.listener.accept().await
            } else {
                std::future::pending().await
            }
        };
        let accepting = async {
            tokio::select! {
                result = listeners[0].listener.accept() => (0, result),
                result = secondary => (1, result),
            }
        };
        let probing = async {
            match route_probe.as_mut() {
                Some(probe) => probe.await,
                None => std::future::pending().await,
            }
        };
        let event = listener_recovery::next_event(accepting, probing, listener_retry.tick()).await;
        let (index, result) = match event {
            listener_recovery::ListenerEvent::Accepted(accepted) => accepted,
            listener_recovery::ListenerEvent::Retry => {
                // One owned in-flight future; missed ticks never duplicate work.
                // Aborting this server drops its command futures via kill_on_drop.
                if route_probe.is_none() {
                    route_probe = Some(Box::pin(probe_listener_routes(owner, intent)));
                }
                continue;
            }
            listener_recovery::ListenerEvent::ProbeCompleted(observed) => {
                route_probe = None;
                let routes = observed?;
                let previous_lan = lan_binding(&listeners);
                listeners =
                    reconcile_listeners(owner, std::mem::take(&mut listeners), &routes).await?;
                reconcile_advertisement(intent, previous_lan, &mut listeners, &mut bonjour);
                if listeners.is_empty() {
                    return Err("MESH_ACCOUNT_NETWORK_UNAVAILABLE".into());
                }
                continue;
            }
        };
        fresh(intent, None).await?;
        let (socket, source) = result.map_err(|_| "MESH_ACCOUNT_NETWORK_UNAVAILABLE")?;
        let IpAddr::V4(peer_ip) = source.ip() else {
            continue;
        };
        let listener = &listeners[index];
        let route = Route {
            local: listener.local,
            peer: peer_ip,
            kind: listener.kind.clone(),
        };
        // Ein unbestätigter Handshake auf einmal, höchstens 9 aktive Teilnehmer.
        let outcome = timeout(
            Duration::from_secs(20),
            accept_peer(owner, intent, socket, route.clone()),
        )
        .await;
        let Ok(Ok((peer, generation, admitted, tls))) = outcome else {
            continue;
        };
        let mut value = state()
            .lock()
            .map_err(|_| "MESH_ACCOUNT_STATE_UNAVAILABLE")?;
        if !peer_current(&value, owner, &peer.peer_device_id, generation) {
            continue;
        }
        if value.peers[&peer.peer_device_id]
            .task
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            continue;
        }
        advance(&mut value.next_peer_generation);
        let generation = value.next_peer_generation;
        let entry = value.peers.get_mut(&peer.peer_device_id).unwrap();
        entry.generation = generation;
        entry.status.state = "connecting";
        let saved_intent = intent.clone();
        let id = peer.peer_device_id.clone();
        entry.task = Some(tokio::spawn(async move {
            match connected(
                owner,
                generation,
                &saved_intent,
                &peer,
                route,
                admitted,
                tls,
                ConnectionRole::Server,
            )
            .await
            {
                Ok(()) => publish_peer(owner, generation, &id, "listening", None),
                Err(error) if transient(&error) => {
                    publish_peer(owner, generation, &id, "listening", Some(&error))
                }
                Err(error) => terminal_peer_failure(owner, generation, &id, &error),
            }
        }));
    }
}
pub(super) async fn server_loop(owner: u64, intent: ConnectionIntent) {
    let mut attempt = 0u32;
    while owner_current(owner) {
        match server_cycle(owner, &intent).await {
            Ok(()) => attempt = 0,
            Err(error) if transient(&error) => {
                if let Ok(mut value) = state().lock() {
                    if value.owner_generation != owner {
                        return;
                    }
                    value.server_state = "blocked";
                    value.error_code = Some(error);
                }
                sleep(Duration::from_secs(
                    2u64.saturating_pow(attempt.min(3) + 1).min(16),
                ))
                .await;
                attempt = attempt.saturating_add(1);
            }
            Err(error) => {
                if let Ok(mut value) = state().lock() {
                    if value.owner_generation != owner {
                        return;
                    }
                    if let Some(intent) = value.intent.as_mut() {
                        for peer in &mut intent.peers {
                            peer.enabled = false;
                        }
                        let _ = profile::save(intent);
                    }
                    // Fremde spätere Peer-Callbacks können den Eigentümerwechsel nicht zurücknehmen.
                    advance(&mut value.owner_generation);
                    advance(&mut value.epoch);
                    for (_, mut peer) in std::mem::take(&mut value.peers) {
                        if let Some(task) = peer.task.take() {
                            task.abort();
                        }
                    }
                    value.reviews.clear();
                    value.server_state = "blocked";
                    value.error_code = Some(error);
                }
                return;
            }
        }
    }
}

#[cfg(test)]
mod listener_retry_tests {
    #[test]
    fn unavailable_listener_routes_retry_but_authority_denials_do_not() {
        assert!(super::transient("MESH_ACCOUNT_NETWORK_UNAVAILABLE"));
        assert!(!super::transient("MESH_ACCOUNT_LOGIN_REQUIRED"));
        assert!(!super::transient("MESH_ACCOUNT_SESSION_CHANGED"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_listener_rebind_preserves_live_connections_and_orderly_close_reuse() {
        use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let first =
                super::bind_account_listener(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
            let SocketAddr::V4(address) = first.local_addr().unwrap() else {
                panic!("The fixture binds only IPv4 loopback");
            };
            assert!(
                super::bind_account_listener(address).is_err(),
                "Address reuse must not share an actively listening endpoint"
            );
            let (connected, accepted) =
                tokio::join!(TcpStream::connect(SocketAddr::V4(address)), first.accept());
            let mut old_client = connected.unwrap();
            let mut old_server = accepted.unwrap().0;
            drop(first);

            // The old accepted socket still owns the same local address.
            let rebound = super::bind_account_listener(address)
                .expect("A new listener must coexist with the old accepted connection");
            assert_eq!(rebound.local_addr().unwrap(), SocketAddr::V4(address));
            old_client.write_all(b"old").await.unwrap();
            let mut old_message = [0; 3];
            old_server.read_exact(&mut old_message).await.unwrap();
            assert_eq!(&old_message, b"old");

            let (connected, accepted) = tokio::join!(
                TcpStream::connect(SocketAddr::V4(address)),
                rebound.accept()
            );
            let mut new_client = connected.unwrap();
            let mut new_server = accepted.unwrap().0;
            new_client.write_all(b"new").await.unwrap();
            let mut new_message = [0; 3];
            new_server.read_exact(&mut new_message).await.unwrap();
            assert_eq!(&new_message, b"new");
            drop(rebound);

            // Complete server-first orderly closes, then immediately reuse the
            // port again without waiting for any kernel TIME_WAIT cleanup.
            old_server.shutdown().await.unwrap();
            let mut eof = [0; 1];
            assert_eq!(old_client.read(&mut eof).await.unwrap(), 0);
            old_client.shutdown().await.unwrap();
            assert_eq!(old_server.read(&mut eof).await.unwrap(), 0);
            new_server.shutdown().await.unwrap();
            assert_eq!(new_client.read(&mut eof).await.unwrap(), 0);
            new_client.shutdown().await.unwrap();
            assert_eq!(new_server.read(&mut eof).await.unwrap(), 0);
            drop((old_client, old_server, new_client, new_server));
            let final_listener = super::bind_account_listener(address)
                .expect("Orderly connection close must not prevent immediate listener reuse");
            assert_eq!(
                final_listener.local_addr().unwrap(),
                SocketAddr::V4(address)
            );
        })
        .await
        .expect("The ephemeral loopback reuse fixture must finish within five seconds");
    }
}

#[cfg(test)]
mod client_renewal_tests {
    use super::*;

    async fn read_prelude(prefix: &[u8]) -> String {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (mut client, (mut server, _)) =
            tokio::try_join!(TcpStream::connect(address), listener.accept()).unwrap();
        server.write_all(prefix).await.unwrap();
        server.shutdown().await.unwrap();
        read_cert(&mut client)
            .await
            .map_err(client_certificate_error)
            .unwrap_err()
    }

    #[tokio::test]
    async fn early_close_retries_but_invalid_certificate_length_stays_denied() {
        for prefix in [&[][..], &[0], &[0, 100, 1]] {
            let error = read_prelude(prefix).await;
            assert_eq!(error, "MESH_CONNECTION_NO_PEER");
            assert!(transient(&error));
        }
        let denied = read_prelude(&[0, 0]).await;
        assert_eq!(denied, "MESH_STAGE4W_CERT_LENGTH_DENIED");
        assert!(!transient(&denied));
    }

    #[test]
    fn prelude_timeout_retries_without_reclassifying_authority_errors() {
        assert!(transient(&client_certificate_error(
            "MESH_STAGE4W_CERT_TIMEOUT".into()
        )));
        for denied in [
            "MESH_CONNECTION_PEER_PIN_MISMATCH",
            "MESH_CONNECTION_TLS_DENIED",
            "MESH_ACCOUNT_PEER_CHANGED",
            "MESH_ACCOUNT_LOGIN_REQUIRED",
            "MESH_ACCOUNT_SESSION_CHANGED",
        ] {
            assert_eq!(client_certificate_error(denied.into()), denied);
            assert!(!transient(denied));
        }
    }

    #[test]
    fn renewal_only_promotes_an_exact_fresh_route_and_preserves_fallbacks() {
        let route = |n| Route {
            local: Ipv4Addr::new(100, 64, 0, 1),
            peer: Ipv4Addr::new(100, 64, 0, n),
            kind: RouteKind::Tailnet,
        };
        let mut routes = [route(2), route(3), route(4)];
        let valid = Instant::now() + Duration::from_secs(20);
        prefer_renewal_route(&mut routes, Some((Instant::now(), route(4))));
        prefer_renewal_route(&mut routes, Some((valid, route(5))));
        let mut changed = route(4);
        changed.local = Ipv4Addr::new(100, 64, 0, 9);
        prefer_renewal_route(&mut routes, Some((valid, changed)));
        assert!(routes == [route(2), route(3), route(4)]);
        prefer_renewal_route(&mut routes, Some((valid, route(4))));
        assert!(routes == [route(4), route(2), route(3)]);
    }
}
