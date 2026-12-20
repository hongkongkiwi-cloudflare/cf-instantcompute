use ic_core::*;
use serde_json::json;
fn quota(used: u32) -> Option<Capacity> {
    Provider::Instabox.capacity(
        &json!({"cost":{"starts":{"nextStartUSD":0,"extraStarts":"fail","windows":[
        {"window":"minute","used":0,"included":30},
        {"window":"hour","used":0,"included":200},
        {"window":"day","used":used,"included":500}
        ]}}}),
    )
}
fn pool() -> Pool {
    serde_json::from_value(json!({"pooling_approved":true,"accounts":[
     {"name":"a","key_env":"A","reserve":10,"runner":"instabox-medium"},
     {"name":"b","key_env":"B"}
    ]}))
    .unwrap()
}
#[test]
fn reservations_protect_last_slot() {
    let p = pool();
    let usage = [quota(489), None];
    let f = Filter::default();
    assert!(p.select(&f, &usage, &[]).is_some());
    assert!(
        p.select(
            &f,
            &usage,
            &[Lease {
                account: "a".into(),
                expires: 60
            }]
        )
        .is_none()
    );
    assert!(p.select(&f, &[quota(490), None], &[]).is_none());
}
#[test]
fn rejects_unsafe_pricing() {
    for price in [None, Some(0.05)] {
        let mut q = quota(0).unwrap();
        q.price = price;
        assert_eq!(q.score(0, 0), None);
    }
    let mut q = quota(0).unwrap();
    q.extras = "pay".into();
    assert_eq!(q.score(0, 0), None);
}
#[test]
fn every_window_required() {
    for n in 0..3 {
        let mut q = quota(0).unwrap();
        q.windows[n].used = q.windows[n].included;
        assert!(q.score(0, 0).is_none());
        q.windows.remove(n);
        assert!(q.score(0, 0).is_none())
    }
}
#[test]
fn strategy_and_failover() {
    let mut p = pool();
    let f = Filter::default();
    let u = [quota(330), quota(120)];
    assert_eq!(p.select(&f, &u, &[]).unwrap().account, "b");
    p.strategy = Strategy::Priority;
    assert_eq!(p.select(&f, &u, &[]).unwrap().account, "a");
    assert_eq!(p.select(&f, &[None, quota(12)], &[]).unwrap().account, "b");
    let f = Filter {
        runner: true,
        ..Default::default()
    };
    assert!(p.select(&f, &[None, quota(12)], &[]).is_none());
}
#[test]
fn approval_and_pinning() {
    let mut p = pool();
    p.pooling_approved = false;
    assert!(
        p.select(&Filter::default(), &[quota(1), quota(1)], &[])
            .is_none()
    );
    let f = Filter {
        account: Some("a".into()),
        ..Default::default()
    };
    assert!(p.select(&f, &[None, quota(1)], &[]).is_none());
    assert_eq!(
        p.select(&f, &[quota(1), quota(1)], &[]).unwrap().account,
        "a"
    );
}
#[test]
fn ambiguous_labels_rejected() {
    let mut p = pool();
    p.accounts[1].runner = p.accounts[0].runner.clone();
    assert!(p.validate().is_err());
    assert!(!valid_label("label\noutput=x"));
}
