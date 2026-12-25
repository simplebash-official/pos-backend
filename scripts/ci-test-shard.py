#!/usr/bin/env python3
"""Runs one share of `cargo test --workspace`, so CI can spread the suite over several machines.

Usage: scripts/ci-test-shard.py <shard> <shards>   (shards count from 1)
       scripts/ci-test-shard.py --list <shards>    (print the shares, run nothing)

Whole test files are shared out, never single tests: tests in one file rely on running in one
process (`static SERIAL` locks, start-up work done once). New test files are picked up from
`cargo metadata`, so nothing has to be registered here.
"""

import json
import subprocess
import sys

# Seconds on a GitHub runner (December 2026), for the files that decide the balance. A stale or
# missing number only makes the shares less even; it never skips a file.
SECONDS = {
    "sqlite_integration_test": 248,
    "sync_device_test": 242,
    "sync_convergence_test": 102,
    "calc_test": 58,
    "quotations_test": 43,
    "sync_cloud_test": 38,
    "sessions_test": 29,
    "document_templates_test": 28,
    "reports_home_test": 26,
    "warranty_claims_test": 19,
    "stock_batches_test": 19,
    "purchase_receipts_test": 19,
    "settings_test": 18,
    "system_setup_test": 17,
    "repair_items_test": 17,
    "job_work_cost_test": 17,
    "gross_profit_test": 17,
    "warranties_test": 15,
    "backup_test": 15,
    "seeding_test": 14,
    "expense_photos_test": 14,
    "print_job_migration_test": 13,
    "print_frame_sizes_test": 13,
    "auth_test": 12,
    "cash_categories_test": 11,
}
DEFAULT_SECONDS = 3


def test_files():
    metadata = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        check=True,
        stdout=subprocess.PIPE,
    ).stdout
    return {
        target["name"]
        for package in json.loads(metadata)["packages"]
        for target in package["targets"]
        if "test" in target["kind"]
    }


def share_out(names, count):
    """Longest first, each to the share with the least work so far."""
    shares = [[] for _ in range(count)]
    loads = [0] * count
    for name in sorted(names, key=lambda n: (-SECONDS.get(n, DEFAULT_SECONDS), n)):
        lightest = loads.index(min(loads))
        shares[lightest].append(name)
        loads[lightest] += SECONDS.get(name, DEFAULT_SECONDS)
    return shares, loads


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    count = int(sys.argv[2])
    shares, loads = share_out(test_files(), count)

    if sys.argv[1] == "--list":
        for number, (names, load) in enumerate(zip(shares, loads), start=1):
            print(f"shard {number}: {len(names)} files, about {load}s: {' '.join(names)}")
        return

    shard = int(sys.argv[1])
    if not 1 <= shard <= count:
        sys.exit(f"shard must be between 1 and {count}")

    arguments = [part for name in shares[shard - 1] for part in ("--test", name)]
    commands = [["cargo", "test", "--workspace", *arguments]]
    if shard == count:
        # The rest of `cargo test --workspace`: unit tests, then doc tests.
        commands.append(["cargo", "test", "--workspace", "--lib", "--bins"])
        commands.append(["cargo", "test", "--workspace", "--doc"])
    for command in commands:
        print("+", " ".join(command), flush=True)
        status = subprocess.run(command).returncode
        if status != 0:
            sys.exit(status)


main()
