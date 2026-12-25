# ------------------------------------------------------------------------------
# Stage 1: Chef Base
# ------------------------------------------------------------------------------
FROM rust:1.98.0-slim-bookworm AS chef

WORKDIR /app

# Install build dependencies and cargo-chef
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    ca-certificates \
    && cargo install cargo-chef --locked \
    && rm -rf /var/lib/apt/lists/*

# ------------------------------------------------------------------------------
# Stage 2: Planner (computes recipe.json for Cargo.lock dependencies)
# ------------------------------------------------------------------------------
FROM chef AS planner

COPY . .
RUN cargo chef prepare --recipe-path recipe.json

# ------------------------------------------------------------------------------
# Stage 3: Dependencies (the only expensive layers worth caching, see deploy.yml)
# ------------------------------------------------------------------------------
FROM chef AS deps

# Cook dependencies from recipe — cached across builds unless Cargo.lock/toml changes
COPY --from=planner /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json

# ------------------------------------------------------------------------------
# Stage 4: Builder (compiles the release binaries)
# ------------------------------------------------------------------------------
FROM deps AS builder

# Copy application source and build release binaries
COPY . .
RUN cargo build --release --timings && \
    strip target/release/simplebash_pos_backend && \
    mkdir -p target/release/bins && \
    for src in src/bin/*.rs; do \
      bin=$(basename "$src" .rs); \
      if [ -f "target/release/$bin" ]; then \
        strip "target/release/$bin" && \
        cp "target/release/$bin" target/release/bins/; \
      fi; \
    done

# ------------------------------------------------------------------------------
# Stage 5: Build timing report (only built on request: `--target timings`)
# ------------------------------------------------------------------------------
FROM scratch AS timings

COPY --from=builder /app/target/cargo-timings/cargo-timing.html /

# ------------------------------------------------------------------------------
# Stage 6: Minimal Runtime Image
# ------------------------------------------------------------------------------
FROM debian:bookworm-slim AS runner

# Install runtime utilities (curl for healthcheck, ca-certificates for TLS, tzdata)
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    tzdata \
    && rm -rf /var/lib/apt/lists/*

# Create non-root system user and group (UID/GID 10001)
RUN groupadd -g 10001 appuser && \
    useradd -u 10001 -g appuser -d /app -s /bin/false -M appuser

WORKDIR /app

# Prepare directory for generated invoice/receipt PDFs, persistent SQLite data, and bin tools with write permission
RUN mkdir -p /app/generated_documents /app/data /app/bin && \
    chown -R appuser:appuser /app

# Copy stripped binaries from builder stage
COPY --from=builder --chown=appuser:appuser /app/target/release/simplebash_pos_backend /app/simplebash_pos_backend
COPY --from=builder --chown=appuser:appuser /app/target/release/bins/ /app/bin/

# No environment defaults: the backend requires every variable (see .env.example) and the
# compose file or `docker run` supplies them.

# Declare persistent volumes for generated invoice/receipt PDF storage and SQLite database
VOLUME ["/app/generated_documents", "/app/data"]

USER appuser

EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD curl -f http://localhost:8080/api/health || exit 1

CMD ["/app/simplebash_pos_backend"]
