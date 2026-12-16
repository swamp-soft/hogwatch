use super::*;
use capacity::MIB;
use std::sync::{Arc, Barrier};

fn machine() -> Frame {
    let mut f = Frame {
        logical_cpus: 8,
        cpu: 0.5,
        ts_unix_ms: now_ms() as i64,
        ..Default::default()
    };
    f.mem.phys_total = 16_384 * MIB;
    f.mem.phys_avail = 8192 * MIB;
    f
}

fn add(name: &str) -> Action {
    Action::Add {
        task: name.into(),
        demand: Demand::default(),
    }
}
fn claim(task: Option<&str>) -> Action {
    Action::Claim {
        task: task.map(str::to_owned),
        id: None,
        worker: "worker".into(),
        ttl: 10,
    }
}

#[test]
fn slots_count_real_load_headroom_and_other_claims() {
    let mut q = Queue::default();
    let mut f = machine();
    let cost = Demand::default();
    let gpu = Demand {
        vram_mib: 2048,
        ..cost
    };
    let cap = Capacity::from_frame(&f, &q);
    assert_eq!(cap.available.millicores, Some(3200));
    assert_eq!(cap.available.memory_mib, Some(7168));
    assert_eq!(cap.estimate(cost).slots, Some(3));
    assert_eq!(cap.estimate(gpu).slots, None);
    f.gpu.available = true;
    f.gpu.vram_total = 8192 * MIB;
    f.gpu.vram_used = 5000 * MIB;
    assert_eq!(Capacity::from_frame(&f, &q).estimate(gpu).slots, Some(1));
    for task in ["one", "two", "three", "four"] {
        q.apply(add(task), 1000, None).unwrap();
    }
    for i in 0..3 {
        q.apply(claim(None), 1000, Some(&f)).unwrap();
        assert_eq!(
            Capacity::from_frame(&f, &q).estimate(cost).slots,
            Some(2 - i)
        );
    }
    assert_eq!(
        q.apply(claim(None), 1000, Some(&f)).unwrap_err(),
        Rejection::Busy("cpu")
    );
    q.expire(11_000).unwrap();
    assert_eq!(q.active(), 0);
    assert_eq!(
        q.jobs().iter().map(|j| j.task.as_str()).collect::<Vec<_>>(),
        ["four", "one", "two", "three"]
    );
    f.mem.phys_avail = 1023 * MIB;
    assert_eq!(
        q.apply(claim(None), 11_000, Some(&f)).unwrap_err(),
        Rejection::Busy("memory")
    );
    f.cpu = f32::NAN;
    assert_eq!(Capacity::from_frame(&f, &q).estimate(cost).slots, None);
    f = machine();
    f.gpu.available = true;
    f.gpu.vram_total = 512 * MIB;
    f.gpu.vram_used = 513 * MIB;
    assert_eq!(Capacity::from_frame(&f, &q).estimate(gpu).slots, None);
}

#[test]
fn editing_waiting_work_preserves_order_and_invalidates_stale_selection() {
    let mut q = Queue::default();
    let first = q.apply(add("first"), 10, None).unwrap();
    q.apply(add("other"), 11, None).unwrap();
    let edit = |id, name: &str| Action::Edit {
        task: "first".into(),
        id: Some(id),
        name: Some(name.into()),
        cost: DemandUpdate {
            millicores: Some(750),
            ..Default::default()
        },
    };
    assert_eq!(
        q.apply(edit(first.id, "other"), 12, None).unwrap_err(),
        Rejection::Duplicate
    );
    let modified = q.apply(edit(first.id, "first"), 13, None).unwrap();
    assert_eq!(
        modified.demand,
        Demand::from_fields("0.75", "1024", "0", "0").unwrap()
    );
    assert_ne!(modified.id, first.id);
    for stale in [
        edit(first.id, "stale"),
        Action::Cancel {
            task: "first".into(),
            id: Some(first.id),
        },
    ] {
        assert_eq!(q.apply(stale, 14, None).unwrap_err(), Rejection::Conflict);
    }
    let renamed = q.apply(edit(modified.id, "renamed"), 15, None).unwrap();
    assert_eq!(q.jobs()[0].task, "renamed");
    assert_eq!(q.jobs()[1].task, "other");
    assert_eq!(
        q.apply(claim(None), 16, Some(&machine())).unwrap().task,
        "renamed"
    );
    let claimed = Action::Edit {
        task: "renamed".into(),
        id: Some(renamed.id),
        name: Some("unavailable".into()),
        cost: Default::default(),
    };
    assert_eq!(q.apply(claimed, 17, None).unwrap_err(), Rejection::Conflict);
    assert!(q.valid());
}

#[test]
fn named_claim_fences_edits_requeues_and_reused_names() {
    let mut q = Queue::default();
    let f = machine();
    let exact = |id| Action::Claim {
        task: Some("job".into()),
        id: Some(id),
        worker: "worker".into(),
        ttl: 10,
    };
    let original = q.apply(add("job"), 0, None).unwrap();
    let revised = q
        .apply(
            Action::Edit {
                task: original.task.clone(),
                id: Some(original.id),
                name: None,
                cost: DemandUpdate {
                    millicores: Some(500),
                    ..Default::default()
                },
            },
            1,
            None,
        )
        .unwrap();
    let stale = |q: &mut Queue, id| {
        let before = q.next;
        assert_eq!(
            q.apply(exact(id), 2, Some(&f)).unwrap_err(),
            Rejection::Conflict
        );
        assert_eq!(q.next, before);
    };
    stale(&mut q, original.id);
    let claimed = q.apply(exact(revised.id), 2, Some(&f)).unwrap();
    assert_eq!(claimed.id, revised.id);
    assert_eq!(claimed.demand, revised.demand);
    stale(&mut q, revised.id);
    q.expire(10_002).unwrap();
    stale(&mut q, revised.id);
    let expired = q.jobs()[0].id;
    q.apply(
        Action::Cancel {
            task: "job".into(),
            id: Some(expired),
        },
        10_003,
        None,
    )
    .unwrap();
    let replacement = q.apply(add("job"), 10_004, None).unwrap();
    stale(&mut q, expired);
    assert!(q.apply(exact(replacement.id), 10_005, Some(&f)).is_ok());
    assert!(q.valid());
}

#[test]
fn coordination_summary_and_status_do_not_expose_lease_receipts() {
    let mut q = Queue::default();
    let f = machine();
    q.apply(add("private-task"), 100, None).unwrap();
    q.apply(add("pending"), 100, None).unwrap();
    q.apply(claim(None), 100, Some(&f)).unwrap();
    let snap = Snapshot { at: 100, queue: q };
    let summary = snap.summary(&f);
    assert_eq!(summary["claimed"], 1);
    assert_eq!(summary["waiting"], 1);
    assert_eq!(summary["estimate"]["slots"], 2);
    for secret in ["private-task", "worker", "lease", "pending"] {
        assert!(!summary.to_string().contains(secret));
    }
    let status = cli::status(&snap, &f, Demand::default(), 1);
    assert_eq!(status["next"], "pending");
    assert_eq!(status["tasks"][0]["worker"], "worker");
    assert!(!status.to_string().contains("lease"));
}

#[test]
fn unknown_vram_cannot_pass_or_starve_a_cpu_task() {
    let mut q = Queue::default();
    let f = machine();
    q.apply(
        Action::Add {
            task: "gpu".into(),
            demand: Demand {
                vram_mib: 1024,
                ..Default::default()
            },
        },
        10,
        None,
    )
    .unwrap();
    q.apply(add("test"), 10, None).unwrap();
    assert_eq!(
        q.apply(claim(Some("gpu")), 10, Some(&f)).unwrap_err(),
        Rejection::Unknown("vram")
    );
    assert_eq!(q.apply(claim(None), 10, Some(&f)).unwrap().task, "test");
}

#[test]
fn expiration_renewal_and_stale_cancellation_cannot_steal_work() {
    let mut q = Queue::default();
    let f = machine();
    let id = q.apply(add("test"), 100, None).unwrap().id;
    assert_eq!(
        q.apply(add("test"), 100, None).unwrap_err(),
        Rejection::Duplicate
    );
    let old = q.apply(claim(None), 100, Some(&f)).unwrap().lease.unwrap();
    let cancel = Action::Cancel {
        task: "test".into(),
        id: Some(id),
    };
    assert_eq!(
        q.apply(cancel.clone(), 100, None).unwrap_err(),
        Rejection::Conflict
    );
    let update = |n| Action::Renew {
        task: "test".into(),
        lease: old.number,
        progress: Some(n),
        ttl: None,
    };
    let j = q.apply(update(45), 5000, None).unwrap();
    assert_eq!(j.lease.as_ref().unwrap().expires_unix_ms, 15000);
    assert_eq!(
        q.apply(update(44), 5001, None).unwrap_err(),
        Rejection::Invalid
    );
    q.expire(14999).unwrap();
    assert_eq!(q.active(), 1);
    q.expire(15000).unwrap();
    assert_eq!(q.active(), 0);
    assert_eq!(
        q.apply(cancel, 15000, None).unwrap_err(),
        Rejection::Conflict
    );
    let new = q
        .apply(claim(None), 15000, Some(&f))
        .unwrap()
        .lease
        .unwrap();
    assert_ne!(old.number, new.number);
    assert_eq!(new.progress, 0);
    let finish = |lease| Action::Finish {
        task: "test".into(),
        lease,
    };
    assert_eq!(
        q.apply(finish(old.number), 15001, None).unwrap_err(),
        Rejection::Conflict
    );
    assert_eq!(
        q.apply(update(85), 15001, None).unwrap_err(),
        Rejection::Conflict
    );
    q.apply(
        Action::Release {
            task: "test".into(),
            lease: new.number,
        },
        15001,
        None,
    )
    .unwrap();
    assert_eq!(q.active(), 0);
    let current = q
        .apply(claim(None), 15002, Some(&f))
        .unwrap()
        .lease
        .unwrap();
    q.apply(finish(current.number), 15003, None).unwrap();
    assert!(q.jobs().is_empty());
}

#[test]
fn snapshot_is_read_only_and_one_racing_worker_wins() {
    let dir =
        std::env::temp_dir().join(format!("hw-queue-test-{}-{}", std::process::id(), now_ms()));
    let store = Store::test(&dir);
    assert!(store.snapshot().unwrap().queue.jobs().is_empty());
    assert!(!dir.exists());
    store.change(add("build"), None).unwrap().unwrap();
    let mut stale = machine();
    stale.ts_unix_ms -= 10_000;
    assert!(matches!(
        store.change(claim(None), Some(&stale)).unwrap(),
        Err(Rejection::Unknown("stale_sample"))
    ));
    let barrier = Arc::new(Barrier::new(8));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let store = store.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                store.change(claim(None), Some(&machine())).unwrap()
            })
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Err(Rejection::Empty)))
            .count(),
        7
    );
    let s = store.snapshot().unwrap();
    assert_eq!(s.queue.active(), 1);
    let path = dir.join("queue-v1.json");
    let mut bad = s.queue;
    bad.jobs[0].demand.memory_mib = 0;
    for data in [
        serde_json::to_vec(&bad).unwrap(),
        vec![b' '; 130 * 1024],
        b"invalid".to_vec(),
    ] {
        std::fs::write(&path, &data).unwrap();
        assert!(store.change(add("new"), None).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), data);
    }
    std::fs::remove_file(path).unwrap();
    std::fs::remove_file(dir.join("queue-v1.lock")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn gpu_load_memory_and_combined_slots_account_for_leases_separately() {
    let mut f = machine();
    let mut q = Queue::default();
    let cost = Demand::default();
    let mix = Demand {
        gpu_pct: 20,
        vram_mib: 2048,
        ..cost
    };
    let cap = Capacity::from_frame(&f, &q);
    assert_eq!(
        (
            cap.compare(cost).cpu,
            cap.compare(cost).gpu,
            cap.compare(cost).combined
        ),
        (Some(3), None, None)
    );
    f.gpu.available = true;
    f.gpu.util = 50.0;
    f.gpu.vram_total = 8192 * MIB;
    let cap = Capacity::from_frame(&f, &q);
    let estimates = cap.compare(cost);
    assert_eq!(
        (estimates.cpu, estimates.gpu, estimates.combined),
        (Some(3), Some(2), Some(2))
    );
    assert_eq!(cap.estimate(mix).limiting, "gpu");
    q.apply(
        Action::Add {
            task: "compute".into(),
            demand: mix,
        },
        10,
        None,
    )
    .unwrap();
    q.apply(claim(None), 11, Some(&f)).unwrap();
    let cap = Capacity::from_frame(&f, &q);
    assert_eq!(
        (cap.available.gpu_pct, cap.available.vram_mib),
        (Some(25), Some(6144))
    );
    assert_eq!(cap.compare(mix).combined, Some(1));
    f.gpu.vram_used = 5_200 * MIB;
    let cap = Capacity::from_frame(&f, &q);
    assert_eq!(cap.compare(mix).gpu, Some(0));
    assert_eq!(cap.estimate(mix).limiting, "vram");
    f.gpu.util = f32::NAN;
    let cap = Capacity::from_frame(&f, &q);
    assert_eq!(cap.compare(mix).gpu, None);
    assert_eq!(cap.estimate(cost).slots, Some(2));
}

#[test]
fn original_cpu_only_task_format_stays_compatible() {
    let json = r#"{"millicores":1500,"memory_mib":4096,"vram_mib":0}"#;
    let d: Demand = serde_json::from_str(json).unwrap();
    assert_eq!(d.gpu_pct, 0);
    assert_eq!(serde_json::to_string(&d).unwrap(), json);
}
