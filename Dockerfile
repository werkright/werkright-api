# Debian 13: the ONNX Runtime library ort links statically needs glibc 2.38 and the libstdc++ of GCC 13.
FROM rust:1-trixie AS build
# cmake builds CTranslate2 and oneDNN for werkright-translate.
RUN apt-get update && apt-get install -y --no-install-recommends cmake && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release -p werkright-api -p werkright-translate \
    && cp target/release/werkright-api target/release/werkright-translate / && mkdir /models \
    && cp "$(gcc -print-file-name=libgomp.so.1)" /libgomp.so.1

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
COPY --from=build /werkright-api /werkright-translate /app/
# oneDNN in werkright-translate needs the GNU OpenMP runtime, which distroless leaves out.
COPY --from=build /libgomp.so.1 /usr/lib/x86_64-linux-gnu/libgomp.so.1
# The pay model release cache, owned by nonroot so a new volume mounted here is writable.
COPY --from=build --chown=65532:65532 /models /models
ENV WR_MODEL_DIR=/models
ENV BIND=0.0.0.0:8080
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=5s --retries=5 CMD ["/app/werkright-api", "health"]
ENTRYPOINT ["/app/werkright-api"]
