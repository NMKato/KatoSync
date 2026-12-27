// Erstellt von NMKato Solutions
//! Ersetzt veraltete Listener anhand frisch beobachteter Bindungen.
//! Ein fehlgeschlagener Probe ist keine neue Route: nur der unverifizierbare
//! Listener wird verworfen; ein anderer verifizierter Pfad bleibt erhalten.
use std::{future::Future, net::Ipv4Addr};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ListenerKind {
    Lan,
    Tailnet,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ListenerBinding {
    pub kind: ListenerKind,
    pub local: Ipv4Addr,
    pub interface_name: Option<String>,
}

impl ListenerBinding {
    fn valid(&self) -> bool {
        let octets = self.local.octets();
        match self.kind {
            ListenerKind::Lan => {
                self.local.is_private()
                    && (1..=254).contains(&octets[3])
                    && self.interface_name.as_deref().is_some_and(|name| {
                        name.len() > 2
                            && name.len() <= 8
                            && name.starts_with("en")
                            && name[2..].bytes().all(|byte| byte.is_ascii_digit())
                    })
            }
            ListenerKind::Tailnet => {
                octets[0] == 100 && (64..=127).contains(&octets[1]) && self.interface_name.is_none()
            }
        }
    }
}

/// Keep an owned pending route probe independent of ready accepts and ticks.
/// Borrowing the probe future here never detaches it from the server lifecycle.
pub(super) enum ListenerEvent<A, P> {
    Accepted(A),
    ProbeCompleted(P),
    Retry,
}
pub(super) async fn next_event<A, P, Accept, Probe, Retry>(
    accept: Accept,
    probe: Probe,
    retry: Retry,
) -> ListenerEvent<A, P>
where
    Accept: Future<Output = A>,
    Probe: Future<Output = P>,
    Retry: Future,
{
    tokio::select! {
        accepted = accept => ListenerEvent::Accepted(accepted),
        observed = probe => ListenerEvent::ProbeCompleted(observed),
        _ = retry => ListenerEvent::Retry,
    }
}

/// `observed` contains only successful current probes. An absent kind means
/// unverified, not permission to reuse a historical address. Duplicate or
/// malformed observations cannot select a route. The caller must recheck fresh
/// account authority before publishing the returned listeners.
pub(super) async fn reconcile<T, Bind, BindingFuture, Identity, Current>(
    existing: Vec<T>,
    observed: &[ListenerBinding],
    mut bind: Bind,
    identity: Identity,
    current: Current,
) -> Result<Vec<T>, ()>
where
    Bind: FnMut(ListenerBinding) -> BindingFuture,
    BindingFuture: Future<Output = Option<T>>,
    Identity: Fn(&T) -> ListenerBinding,
    Current: Fn() -> bool,
{
    if !current() {
        return Err(());
    }
    let mut desired = Vec::new();
    for kind in [ListenerKind::Lan, ListenerKind::Tailnet] {
        let mut matches = observed.iter().filter(|entry| entry.kind == kind);
        if let Some(binding) = matches.next() {
            if matches.next().is_none() && binding.valid() {
                desired.push(binding.clone());
            }
        }
    }
    let mut retained = Vec::new();
    for listener in existing {
        let binding = identity(&listener);
        if desired.contains(&binding)
            && !retained.iter().any(|entry| {
                let prior = identity(entry);
                prior.kind == binding.kind || prior.local == binding.local
            })
        {
            retained.push(listener);
        }
        // Dropping a stale socket before rebinding also handles a changed
        // interface that still owns the same IP address and listening port.
    }
    for binding in desired {
        if !current() {
            return Err(());
        }
        if retained.iter().any(|entry| {
            let prior = identity(entry);
            prior.kind == binding.kind || prior.local == binding.local
        }) {
            continue;
        }
        let candidate = bind(binding.clone()).await;
        // A Stop/logout while the bind was pending must not install its result.
        if !current() {
            return Err(());
        }
        if let Some(listener) = candidate {
            if identity(&listener) == binding {
                retained.push(listener);
            }
        }
    }
    if !current() {
        return Err(());
    }
    Ok(retained)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        future::{ready, Future},
        pin::pin,
        rc::Rc,
        sync::Arc,
        task::{Context, Poll, Wake, Waker},
    };

    fn complete<T>(future: impl Future<Output = T>) -> T {
        struct NoWake;
        impl Wake for NoWake {
            fn wake(self: Arc<Self>) {}
        }
        let waker = Waker::from(Arc::new(NoWake));
        match pin!(future).poll(&mut Context::from_waker(&waker)) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("Die Testbinder benötigen weder Netzwerk noch einen Executor"),
        }
    }
    fn lan() -> ListenerBinding {
        ListenerBinding {
            kind: ListenerKind::Lan,
            local: Ipv4Addr::new(192, 168, 1, 2),
            interface_name: Some("en0".into()),
        }
    }
    fn tailnet() -> ListenerBinding {
        ListenerBinding {
            kind: ListenerKind::Tailnet,
            local: Ipv4Addr::new(100, 64, 0, 2),
            interface_name: None,
        }
    }
    #[derive(Debug, Eq, PartialEq)]
    struct Listener {
        binding: ListenerBinding,
        handle: u8,
    }
    fn listener(binding: ListenerBinding, handle: u8) -> Listener {
        Listener { binding, handle }
    }
    fn binding(value: &Listener) -> ListenerBinding {
        value.binding.clone()
    }

    #[test]
    fn ready_accept_is_serviced_while_the_owned_route_probe_is_pending() {
        let mut probe = Box::pin(std::future::pending::<Vec<ListenerBinding>>());
        let event = complete(next_event(
            ready("accepted"),
            probe.as_mut(),
            std::future::pending::<()>(),
        ));
        assert!(matches!(event, ListenerEvent::Accepted("accepted")));
    }

    #[test]
    fn stopping_drops_the_pending_probe_and_rejects_late_route_installation() {
        struct PendingProbe(Rc<Cell<bool>>);
        impl Future for PendingProbe {
            type Output = Vec<ListenerBinding>;
            fn poll(self: std::pin::Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
                Poll::Pending
            }
        }
        impl Drop for PendingProbe {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }
        let dropped = Rc::new(Cell::new(false));
        let mut probe = Box::pin(PendingProbe(dropped.clone()));
        let event = complete(next_event(
            ready("accepted"),
            probe.as_mut(),
            std::future::pending::<()>(),
        ));
        assert!(matches!(event, ListenerEvent::Accepted("accepted")));
        assert!(!dropped.get(), "An accept must not cancel the owned probe");
        drop(probe);
        assert!(
            dropped.get(),
            "Server cancellation must drop pending probe work"
        );

        let bind_called = Cell::new(false);
        let late = complete(reconcile(
            Vec::<Listener>::new(),
            &[lan()],
            |candidate| {
                bind_called.set(true);
                ready(Some(listener(candidate, 1)))
            },
            binding,
            || false,
        ));
        assert!(late.is_err());
        assert!(!bind_called.get());
    }

    #[test]
    fn unchanged_verified_routes_keep_their_handles_without_rebinding() {
        let observed = [lan(), tailnet()];
        let result = complete(reconcile(
            vec![listener(lan(), 1), listener(tailnet(), 2)],
            &observed,
            |_| -> std::future::Ready<Option<Listener>> {
                panic!("A healthy listener must not be rebound")
            },
            binding,
            || true,
        ));
        assert_eq!(
            result.unwrap(),
            [listener(lan(), 1), listener(tailnet(), 2)]
        );
    }

    #[test]
    fn changed_lan_address_replaces_only_the_stale_listener() {
        let mut changed = lan();
        changed.local = Ipv4Addr::new(192, 168, 2, 20);
        let attempts = RefCell::new(Vec::new());
        let result = complete(reconcile(
            vec![listener(lan(), 1), listener(tailnet(), 2)],
            &[changed.clone(), tailnet()],
            |candidate| {
                attempts.borrow_mut().push(candidate.clone());
                ready(Some(listener(candidate, 3)))
            },
            binding,
            || true,
        ))
        .unwrap();
        assert_eq!(
            result,
            [listener(tailnet(), 2), listener(changed.clone(), 3)]
        );
        assert_eq!(*attempts.borrow(), [changed]);
    }

    #[test]
    fn same_address_on_a_different_interface_requires_a_new_listener() {
        let mut changed = lan();
        changed.interface_name = Some("en1".into());
        let result = complete(reconcile(
            vec![listener(lan(), 1), listener(tailnet(), 2)],
            &[changed.clone(), tailnet()],
            |candidate| ready(Some(listener(candidate, 3))),
            binding,
            || true,
        ))
        .unwrap();
        assert_eq!(result, [listener(tailnet(), 2), listener(changed, 3)]);
    }

    #[test]
    fn changed_overlay_address_preserves_the_verified_lan() {
        let mut changed = tailnet();
        changed.local = Ipv4Addr::new(100, 72, 0, 20);
        let result = complete(reconcile(
            vec![listener(lan(), 1), listener(tailnet(), 2)],
            &[lan(), changed.clone()],
            |candidate| ready(Some(listener(candidate, 3))),
            binding,
            || true,
        ))
        .unwrap();
        assert_eq!(result, [listener(lan(), 1), listener(changed, 3)]);
    }

    #[test]
    fn transient_probe_error_retires_only_unverified_route_then_recovers() {
        // A failed LAN probe supplies no replacement address. The healthy
        // overlay handle must survive both the failure and the later recovery.
        let first = complete(reconcile(
            vec![listener(lan(), 1), listener(tailnet(), 2)],
            &[tailnet()],
            |candidate| ready(Some(listener(candidate, 3))),
            binding,
            || true,
        ))
        .unwrap();
        assert_eq!(first, [listener(tailnet(), 2)]);
        let second = complete(reconcile(
            first,
            &[lan(), tailnet()],
            |candidate| ready(Some(listener(candidate, 4))),
            binding,
            || true,
        ))
        .unwrap();
        assert_eq!(second, [listener(tailnet(), 2), listener(lan(), 4)]);
    }

    #[test]
    fn confirmed_address_change_cannot_fall_back_to_old_binding_after_bind_failure() {
        let mut changed = lan();
        changed.local = Ipv4Addr::new(192, 168, 2, 20);
        let first = complete(reconcile(
            vec![listener(lan(), 1), listener(tailnet(), 2)],
            &[changed.clone(), tailnet()],
            |_| ready(None::<Listener>),
            binding,
            || true,
        ))
        .unwrap();
        assert_eq!(first, [listener(tailnet(), 2)]);
        let second = complete(reconcile(
            first,
            &[changed.clone(), tailnet()],
            |candidate| ready(Some(listener(candidate, 3))),
            binding,
            || true,
        ))
        .unwrap();
        assert_eq!(second, [listener(tailnet(), 2), listener(changed, 3)]);
    }

    #[test]
    fn initial_bind_failures_are_retryable_without_inventing_a_route() {
        let first = complete(reconcile(
            Vec::<Listener>::new(),
            &[lan(), tailnet()],
            |_| ready(None::<Listener>),
            binding,
            || true,
        ))
        .unwrap();
        assert!(first.is_empty());
        let second = complete(reconcile(
            first,
            &[lan(), tailnet()],
            |candidate| ready(Some(listener(candidate, 1))),
            binding,
            || true,
        ))
        .unwrap();
        assert_eq!(second.len(), 2);
    }

    #[test]
    fn wildcard_public_and_ambiguous_routes_are_not_bound() {
        let mut wildcard = lan();
        wildcard.local = Ipv4Addr::UNSPECIFIED;
        let mut external = tailnet();
        external.local = Ipv4Addr::new(8, 8, 8, 8);
        let mut other_lan = lan();
        other_lan.local = Ipv4Addr::new(192, 168, 1, 3);
        let mut wrong_interface = lan();
        wrong_interface.interface_name = Some("utun0".into());
        for observed in [
            vec![wildcard],
            vec![external],
            vec![wrong_interface],
            vec![lan(), other_lan],
        ] {
            let calls = Cell::new(0);
            let result = complete(reconcile(
                Vec::<Listener>::new(),
                &observed,
                |candidate| {
                    calls.set(calls.get() + 1);
                    ready(Some(listener(candidate, 1)))
                },
                binding,
                || true,
            ))
            .unwrap();
            assert!(result.is_empty());
            assert_eq!(calls.get(), 0);
        }
    }

    #[test]
    fn binder_cannot_substitute_an_unobserved_route() {
        let result = complete(reconcile(
            vec![listener(tailnet(), 1)],
            &[lan(), tailnet()],
            |_| ready(Some(listener(tailnet(), 2))),
            binding,
            || true,
        ))
        .unwrap();
        assert_eq!(result, [listener(tailnet(), 1)]);
    }

    #[test]
    fn duplicate_existing_handles_are_pruned_to_at_most_two_distinct_routes() {
        let result = complete(reconcile(
            vec![
                listener(lan(), 1),
                listener(lan(), 2),
                listener(tailnet(), 3),
                listener(tailnet(), 4),
            ],
            &[lan(), tailnet()],
            |candidate| ready(Some(listener(candidate, 5))),
            binding,
            || true,
        ))
        .unwrap();
        assert_eq!(result, [listener(lan(), 1), listener(tailnet(), 3)]);
    }

    #[test]
    fn cancellation_before_reconciliation_never_calls_the_binder() {
        let called = Cell::new(false);
        let result = complete(reconcile(
            vec![listener(lan(), 1)],
            &[tailnet()],
            |candidate| {
                called.set(true);
                ready(Some(listener(candidate, 2)))
            },
            binding,
            || false,
        ));
        assert!(result.is_err());
        assert!(!called.get());
    }

    #[test]
    fn cancellation_during_bind_drops_the_unpublished_listener() {
        struct DroppedListener {
            binding: ListenerBinding,
            dropped: Rc<Cell<usize>>,
        }
        impl Drop for DroppedListener {
            fn drop(&mut self) {
                self.dropped.set(self.dropped.get() + 1);
            }
        }
        let current = Cell::new(true);
        let dropped = Rc::new(Cell::new(0));
        let result = complete(reconcile(
            Vec::<DroppedListener>::new(),
            &[lan()],
            |candidate| {
                current.set(false);
                ready(Some(DroppedListener {
                    binding: candidate,
                    dropped: dropped.clone(),
                }))
            },
            |entry| entry.binding.clone(),
            || current.get(),
        ));
        assert!(result.is_err());
        assert_eq!(dropped.get(), 1);
    }
}
