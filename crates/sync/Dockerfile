# Built from the repository root: docker build -f crates/sync/Dockerfile .
# Debian 13 like the API image: both builds share the target cache, so their C objects must come from one toolchain.
FROM rust:1-trixie AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release -p werkright-sync && cp target/release/werkright-sync /werkright-sync

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
WORKDIR /app
COPY --from=build /werkright-sync /app/werkright-sync
# The private werkright-sites checkout is mounted read only, WR_SITES points at its sites folder. Browser sources
# reach the sitedriver-chrome container through SITEDRIVER_CDP_URL.
ENTRYPOINT ["/app/werkright-sync"]
CMD ["daemon"]
