use super::*;
use serde_json::json;
use std::sync::Mutex;

struct Read {
    pages: Vec<Result<Value, AccessOutcome>>,
    calls: Mutex<usize>,
}
impl OrkaRead for Read {
    fn get<'a>(
        &'a self,
        _: &'a Client,
        _: &'a TargetBinding,
        _: &'a str,
        resource: OrkaResource,
        _: &'a str,
        _: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<Value, AccessOutcome>> + Send + 'a>> {
        Box::pin(async move {
            if resource == OrkaResource::Providers {
                return Ok(
                    json!({"items":[{"metadata":{"name":"selected","namespace":"agents"},"spec":{"defaultModel":"exact"}}],"metadata":{}}),
                );
            }
            let mut call = self.calls.lock().unwrap();
            let page = self.pages[(*call).min(self.pages.len() - 1)].clone();
            *call += 1;
            page
        })
    }
}
fn access(read: Arc<dyn OrkaRead>) -> RemoteAccess {
    RemoteAccess {
        creator: Client::try_from(kube::Config::new("https://127.0.0.1:1".parse().unwrap()))
            .unwrap(),
        bearer: Arc::new(crate::clusters::bearer::Bearer::fixed(
            "fixture-bearer".into(),
            None,
        )),
        creator_bearer: "fixture-creator".into(),
        binding: TargetBinding {
            cluster_identity: "fixture-cluster".into(),
            context_id: ContextId(Uuid::new_v4()),
            context_name: "test".into(),
            server_address: "https://127.0.0.1:1".into(),
            service_name: "orka".into(),
            service_namespace: "control".into(),
            service_uid: "svc".into(),
            deployment_name: "orka".into(),
            deployment_namespace: "control".into(),
            deployment_uid: "dep".into(),
            watched_namespace: "agents".into(),
            image: "fixture-image".into(),
            api_port: 8080,
        },
        orka: read,
        providers: vec![ProviderView {
            id: ProviderId(Uuid::nil()),
            name: "selected".into(),
            ready: true,
        }],
        account: None,
    }
}
struct StalledRead;
impl OrkaRead for StalledRead {
    fn get<'a>(
        &'a self,
        _: &'a Client,
        _: &'a TargetBinding,
        _: &'a str,
        _: OrkaResource,
        _: &'a str,
        _: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<Value, AccessOutcome>> + Send + 'a>> {
        Box::pin(async {
            Check::OrkaPodSelection.begin();
            // The enclosing read expires while the inner forward is still opening.
            std::future::pending().await
        })
    }
}
#[tokio::test(start_paused = true)]
async fn enclosing_read_deadline_reports_the_active_forward_step() {
    let access = access(Arc::new(StalledRead));
    let result = ACTIVE_CHECK
        .scope(
            std::cell::Cell::new(Check::OrkaIdentity),
            access.read(OrkaResource::WhoAmI, None),
        )
        .await;
    assert_eq!(
        result,
        Err(Check::OrkaPodSelection.fail(CheckResult::TimedOut))
    );
}
#[tokio::test]
async fn remote_catalog_pages_are_complete_and_never_partial_after_error_or_cycle() {
    use bridge_runtime_protocol::CatalogSection;
    for (pages, ready, count) in [
        (
            vec![
                Ok(json!({"items":[{"name":"one","builtin":true}],"metadata":{"continue":"next"}})),
                Ok(
                    json!({"items":[{"name":"two","builtin":false,"namespace":"agents"}],"metadata":{}}),
                ),
            ],
            true,
            2,
        ),
        (
            vec![
                Ok(json!({"items":[{"name":"one","builtin":true}],"metadata":{"continue":"next"}})),
                Err(AccessOutcome::Denied),
            ],
            false,
            2,
        ),
        (
            vec![Ok(json!({"items":[],"metadata":{"continue":"loop"}}))],
            false,
            2,
        ),
        (
            vec![Ok(json!({"items":[],"metadata":{"continue":42}}))],
            false,
            1,
        ),
        (
            vec![Ok(
                json!({"items":[{"name":"fixture-bearer","builtin":true}],"metadata":{}}),
            )],
            false,
            1,
        ),
        (
            vec![Ok(
                json!({"items":[{"name":"fixture-creator","builtin":true}],"metadata":{}}),
            )],
            false,
            1,
        ),
    ] {
        let read = Arc::new(Read {
            pages,
            calls: Mutex::new(0),
        });
        let access = access(read.clone());
        let result = access
            .designer_catalog(&*read, ProviderId(Uuid::nil()))
            .await
            .unwrap();
        assert_eq!(result.default_model.as_deref(), Some("exact"));
        if ready {
            assert!(
                matches!(result.catalog.tools, CatalogSection::Ready { ref items } if items.len() == 2)
            );
        } else {
            assert_eq!(result.catalog.tools, CatalogSection::Unavailable {});
        }
        assert_eq!(*read.calls.lock().unwrap(), count);
        assert!(access
            .designer_catalog(&*read, ProviderId(Uuid::new_v4()))
            .await
            .is_err());
    }
}
#[tokio::test]
async fn remote_catalog_total_budget_rejects_an_oversized_inventory() {
    use bridge_runtime_protocol::{CatalogSection, MAX_CATALOG_ITEMS};
    for page in [
        json!({"items":[{"name":"one","builtin":true,"description":"x".repeat(1024*1024)}],"metadata":{}}),
        json!({"items":vec![json!({"name":"one","builtin":true}); MAX_CATALOG_ITEMS+1],"metadata":{}}),
    ] {
        let read = Arc::new(Read {
            pages: vec![Ok(page)],
            calls: Mutex::new(0),
        });
        let result = access(read.clone())
            .designer_catalog(&*read, ProviderId(Uuid::nil()))
            .await
            .unwrap();
        assert_eq!(result.catalog.tools, CatalogSection::Unavailable {});
    }
}
#[tokio::test]
async fn catalog_command_rejects_unconfirmed_ids_without_reading_configuration() {
    use super::super::commands::ClusterSession;
    let session = ClusterSession::default();
    assert!(session
        .catalog(&Uuid::new_v4().to_string(), &Uuid::new_v4().to_string())
        .await
        .is_err());
}
/// Mints the renewed token, as TokenRequest would for the confirmed account.
struct Renew;
impl Mint for Renew {
    fn mint<'a>(&'a self, _: Guard<'a>) -> MintFuture<'a> {
        Box::pin(async {
            Ok(Minted {
                token: "renewed-fixture-token".into(),
                expires: Instant::now() + Duration::from_secs(600),
            })
        })
    }
}
// A renewal comes before the replaced token's expiry, and the server still accepts it until then:
// a reply that echoes it is refused like one that echoes the token sent.
#[tokio::test(start_paused = true)]
async fn a_reply_echoing_the_token_a_renewal_replaced_is_refused() {
    let read = Arc::new(Read {
        pages: vec![Ok(
            json!({"items":[],"metadata":{},"status":{"answer":"first-fixture-token"}}),
        )],
        calls: Mutex::new(0),
    });
    let mut access = access(read.clone());
    access.bearer = Arc::new(Bearer::minted(
        Minted {
            token: "first-fixture-token".into(),
            expires: Instant::now() + Duration::from_secs(600),
        },
        Arc::new(Renew),
    ));
    // Past the renewal point, before the first token's expiry.
    tokio::time::advance(Duration::from_secs(500)).await;
    let reply = access.read_via(&*read, OrkaResource::Agents, None).await;
    assert_eq!(access.bearer.peek(), "renewed-fixture-token");
    assert!(reply.is_err(), "{reply:?}");
}
// Orka authenticates a read before answering it: a renewed token rejected at once means no
// renewal can help, so the access shows as lost at once and is not read with again.
#[tokio::test(start_paused = true)]
async fn a_renewed_token_rejected_again_loses_the_access_without_another_read() {
    let rejected = OrkaResource::Agents
        .check()
        .fail(CheckResult::AuthenticationRejected);
    let read = Arc::new(Read {
        pages: vec![Err(rejected)],
        calls: Mutex::new(0),
    });
    let mut access = access(read.clone());
    access.bearer = Arc::new(Bearer::minted(
        Minted {
            token: "first-fixture-token".into(),
            expires: Instant::now() + Duration::from_secs(600),
        },
        Arc::new(Renew),
    ));
    let reply = access.read_via(&*read, OrkaResource::Agents, None).await;
    assert!(reply.is_err(), "{reply:?}");
    assert_eq!(access.bearer.peek(), "renewed-fixture-token");
    assert_eq!(*read.calls.lock().unwrap(), 2);
    assert!(access.bearer.lost(), "lost at once, not on the next read");
    assert!(access
        .read_via(&*read, OrkaResource::Agents, None)
        .await
        .is_err());
    assert_eq!(*read.calls.lock().unwrap(), 2);
}
/// Issues the renewed token, guards it and shows it to Orka (as the identity check does), then
/// waits to be released before the renewal adopts it.
struct Gated {
    shown: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
impl Mint for Gated {
    fn mint<'a>(&'a self, guard: Guard<'a>) -> MintFuture<'a> {
        Box::pin(async move {
            let expires = Instant::now() + Duration::from_secs(600);
            assert!(guard.add("renewed-fixture-token", expires));
            self.shown.notify_one();
            self.release.notified().await;
            Ok(Minted {
                token: "renewed-fixture-token".into(),
                expires,
            })
        })
    }
}
/// Answers once released, echoing the token the renewal issued.
struct Delayed(tokio::sync::Notify);
impl OrkaRead for Delayed {
    fn get<'a>(
        &'a self,
        _: &'a Client,
        _: &'a TargetBinding,
        _: &'a str,
        _: OrkaResource,
        _: &'a str,
        _: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<Value, AccessOutcome>> + Send + 'a>> {
        Box::pin(async move {
            self.0.notified().await;
            Ok(json!({"items":[],"metadata":{},"status":{"answer":"renewed-fixture-token"}}))
        })
    }
}
// A renewal that shows Orka a new token while a read is pending must not let the read's reply
// carry it, neither while the renewal is still under way nor after it adopts the token.
#[tokio::test(start_paused = true)]
async fn a_pending_reply_echoing_a_token_issued_by_a_concurrent_renewal_is_refused() {
    for adopted_first in [false, true] {
        let mint = Arc::new(Gated {
            shown: Default::default(),
            release: Default::default(),
        });
        let read = Arc::new(Delayed(Default::default()));
        let mut access = access(Arc::new(Read {
            pages: vec![],
            calls: Mutex::new(0),
        }));
        access.bearer = Arc::new(Bearer::minted(
            Minted {
                token: "first-fixture-token".into(),
                expires: Instant::now() + Duration::from_secs(600),
            },
            mint.clone(),
        ));
        let pending = async {
            let reply = access.read_via(&*read, OrkaResource::Agents, None).await;
            mint.release.notify_one();
            reply
        };
        let renewal = access.bearer.rejected("first-fixture-token");
        let arrive = async {
            mint.shown.notified().await;
            if adopted_first {
                mint.release.notify_one();
                while access.bearer.peek() != "renewed-fixture-token" {
                    tokio::task::yield_now().await;
                }
            }
            read.0.notify_one();
        };
        let (reply, renewed, ()) = tokio::join!(pending, renewal, arrive);
        assert!(reply.is_err(), "adopted first: {adopted_first}: {reply:?}");
        assert_eq!(renewed.as_deref(), Ok("renewed-fixture-token"));
    }
}
