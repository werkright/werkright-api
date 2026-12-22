# Debian 13: the ONNX Runtime library ort links statically needs glibc 2.38 and the libstdc++ of GCC 13.
FROM rust:1-trixie AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release -p werkright-api && cp target/release/werkright-api /werkright-api && mkdir /models

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
COPY --from=build /werkright-api /app/werkright-api
# The pay model release cache, owned by nonroot so a new volume mounted here is writable.
COPY --from=build --chown=65532:65532 /models /models
ENV WR_MODEL_DIR=/models
ENV BIND=0.0.0.0:8080
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=5s --retries=5 CMD ["/app/werkright-api", "health"]
ENTRYPOINT ["/app/werkright-api"]
