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
fn every_window_enforced_and_minute_optional() {
    for n in 0..3 {
        let mut q = quota(0).unwrap();
        q.windows[n].used = q.windows[n].included;
        assert!(q.score(0, 0).is_none());
        let name = q.windows.remove(n).window;
        if name == "minute" {
            assert!(q.score(0, 0).is_some());
        } else {
            assert!(q.score(0, 0).is_none());
        }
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
fn free_tier_quota(used_day: u32, machines: u32) -> Option<Capacity> {
    Provider::Instabox.capacity(&json!({
        "machines": machines,
        "limits": {
            "maxMachines": 1,
            "machineSpec": {"vcpus": 4, "memMiB": 8192, "persistentDiskGiB": 20},
            "machineSpecs": [{"vcpus": 4, "memMiB": 8192, "persistentDiskGiB": 20}]
        },
        "cost": {
            "starts": {
                "nextStartUSD": 0,
                "extraStarts": "fail",
                "windows": [
                    {"window": "day", "used": used_day, "included": 100},
                    {"window": "hour", "used": 0, "included": 50}
                ]
            }
        }
    }))
}
fn pro_quota(used_day: u32, machines: u32) -> Option<Capacity> {
    Provider::Instabox.capacity(&json!({
        "machines": machines,
        "limits": {
            "maxMachines": 500,
            "machineSpecs": [
                {"vcpus": 4, "memMiB": 8192, "persistentDiskGiB": 20},
                {"vcpus": 2, "memMiB": 4096, "persistentDiskGiB": 20},
                {"vcpus": 8, "memMiB": 16384, "persistentDiskGiB": 20}
            ]
        },
        "cost": {
            "starts": {
                "nextStartUSD": 0,
                "extraStarts": "fail",
                "windows": [
                    {"window": "day", "used": used_day, "included": 500},
                    {"window": "hour", "used": 0, "included": 200},
                    {"window": "minute", "used": 0, "included": 30}
                ]
            }
        }
    }))
}
#[test]
fn free_tier_missing_minute_window_and_concurrency_cap() {
    let p = pool();
    // Free tier (account b) has no minute window and 0 machines: eligible and beats heavily used pro (account a).
    let u = [pro_quota(400, 9), free_tier_quota(0, 0)];
    let medium = Filter {
        vcpus: Some(4),
        mem_mib: Some(8192),
        ..Default::default()
    };
    assert_eq!(p.select(&medium, &u, &[]).unwrap().account, "b");

    // Once free tier has 1 active machine (maxMachines == 1), route to pro instead.
    let u_busy = [pro_quota(400, 9), free_tier_quota(0, 1)];
    assert_eq!(p.select(&medium, &u_busy, &[]).unwrap().account, "a");

    // A pending lease on free tier also blocks a second concurrent machine.
    let lease = [Lease {
        account: "b".into(),
        expires: 60,
    }];
    assert_eq!(p.select(&medium, &u, &lease).unwrap().account, "a");
}
#[test]
fn free_tier_machine_spec_filtering() {
    let p = pool();
    let u = [pro_quota(400, 9), free_tier_quota(0, 0)];

    // Small (2/4096) and Large (8/16384) are not supported by free tier -> must pick pro (a).
    let small = Filter {
        vcpus: Some(2),
        mem_mib: Some(4096),
        ..Default::default()
    };
    assert_eq!(p.select(&small, &u, &[]).unwrap().account, "a");

    let large = Filter {
        vcpus: Some(8),
        mem_mib: Some(16384),
        ..Default::default()
    };
    assert_eq!(p.select(&large, &u, &[]).unwrap().account, "a");

    // If only free tier is available, unsupported spec returns None.
    assert!(
        p.select(&large, &[None, free_tier_quota(0, 0)], &[])
            .is_none()
    );
}
