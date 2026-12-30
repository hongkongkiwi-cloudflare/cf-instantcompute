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

fn pro_pay_quota(used_day: u32, extra_day_usd: f64, cap_usd: f64) -> Option<Capacity> {
    let next_start = if used_day >= 500 { 0.05 } else { 0.0 };
    Provider::Instabox.capacity(&json!({
        "org": {"tier": "pro"},
        "machines": 0,
        "limits": {
            "maxMachines": 500,
            "machineSpecs": [
                {"vcpus": 4, "memMiB": 8192, "persistentDiskGiB": 20},
                {"vcpus": 2, "memMiB": 4096, "persistentDiskGiB": 20}
            ]
        },
        "cost": {
            "starts": {
                "nextStartUSD": next_start,
                "extraStarts": "pay",
                "extraDayUSD": extra_day_usd,
                "extraDayCapUSD": cap_usd,
                "enforced": true,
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
fn api_ci_skips_free_tier_accounts() {
    let p = pool();
    let free_only = Provider::Instabox.capacity(&json!({
        "org": {"tier": "free"},
        "machines": 0,
        "limits": {"maxMachines": 1, "machineSpecs": [{"vcpus": 4, "memMiB": 8192}]},
        "cost": {
            "starts": {
                "nextStartUSD": 0,
                "extraStarts": "fail",
                "windows": [
                    {"window": "day", "used": 0, "included": 100},
                    {"window": "hour", "used": 0, "included": 50}
                ]
            }
        }
    }));
    let u = [None, free_only];
    // Preview / non-api_ci still sees free tier, but api_ci skips free tier (InstaBox 403 template_job_only).
    assert_eq!(p.select(&Filter::default(), &u, &[]).unwrap().account, "b");
    let api_ci = Filter {
        api_ci: true,
        ..Default::default()
    };
    assert!(p.select(&api_ci, &u, &[]).is_none());
}

#[test]
fn pro_pay_included_vs_capped_paid_tiers() {
    let p = pool();
    // Exhausted included starts (500/500), $0 spent of $5/day cap.
    let u = [pro_pay_quota(500, 0.0, 5.0), None];
    let tier1 = Filter {
        api_ci: true,
        allow_paid: false,
        ..Default::default()
    };
    // Tier 1 must NOT use paid starts (lets overflow run first).
    assert!(p.select(&tier1, &u, &[]).is_none());
    // Tier 3 (allow_paid: true) uses paid starts within extraDayCapUSD.
    let tier3 = Filter {
        api_ci: true,
        allow_paid: true,
        ..Default::default()
    };
    assert_eq!(p.select(&tier3, &u, &[]).unwrap().account, "a");
    // Once extraDayCapUSD is reached ($5.00 / $5.00), Tier 3 stops.
    let capped = [pro_pay_quota(500, 5.0, 5.0), None];
    assert!(p.select(&tier3, &capped, &[]).is_none());
    // When included starts remain (100/500), Tier 1 uses them even with extraStarts == "pay".
    let included = [pro_pay_quota(100, 0.0, 5.0), None];
    assert_eq!(p.select(&tier1, &included, &[]).unwrap().account, "a");
}
