use criterion::{Criterion, black_box, criterion_group, criterion_main};

fn bench_backup_record_serialization(c: &mut Criterion) {
    use serde_json::json;

    let mock_rows: Vec<_> = (0..1000)
        .map(|i| {
            json!({
                "id": format!("inv_{i}"),
                "invoice_number": format!("INV-{:06}", i),
                "total_cents": 145000,
                "customer_id": "cust_12345",
                "cashier_id": "usr_999",
                "items_count": 4,
                "created_at": "2026-09-13T12:00:00Z"
            })
        })
        .collect();

    c.bench_function("backup_serialize_1000_rows_json", |b| {
        b.iter(|| {
            let serialized = serde_json::to_string(black_box(&mock_rows)).unwrap();
            black_box(serialized);
        });
    });
}

criterion_group!(benches, bench_backup_record_serialization);
criterion_main!(benches);
