# A small image that runs an Agent Board hub. deploy/compose.yaml puts HTTPS in front of it.
#
#   docker build -t ghcr.io/petroud/agentboard .                  builds from source
#   docker build --build-arg BINARY=prebuilt .                   uses the release archives in dist/
#   docker run -p 127.0.0.1:2627:2627 -v agentboard:/data ghcr.io/petroud/agentboard --url http://localhost:2627
#
# To listen on another port, set AGENTBOARD_PORT. Don't use --port, because the health check reads only the variable.

ARG BINARY=source

FROM rust:1.100-alpine@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32 AS source
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
	cargo build --release --locked && install -D target/release/agentboard /out/agentboard && mkdir /out/data

# This stage always runs on the CPU of the build machine. So a build for another CPU needs no emulation.
FROM --platform=$BUILDPLATFORM alpine:3.25@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e AS prebuilt
ARG TARGETARCH
COPY dist/agentboard-*-unknown-linux-musl.tar.gz /
RUN mkdir -p /out/data && \
	case "$TARGETARCH" in amd64) cpu=x86_64 ;; arm64) cpu=aarch64 ;; esac && \
	tar -xzf "/agentboard-$cpu-unknown-linux-musl.tar.gz" -C /out agentboard

# hadolint ignore=DL3006
FROM ${BINARY} AS binary

FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5
COPY --from=binary /out/agentboard /usr/local/bin/agentboard
COPY --from=binary --chown=65532:65532 /out/data /data
ENV AGENTBOARD_HOME=/data
USER 65532:65532
VOLUME /data
EXPOSE 2627
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --start-interval=1s CMD ["agentboard", "healthz"]
ENTRYPOINT ["agentboard", "up", "--host", "0.0.0.0"]
