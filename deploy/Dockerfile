FROM rust:1.97-bookworm AS build
ARG CARGO_BUILD_JOBS=2
ARG SERVICE_BINARY
WORKDIR /build
RUN apt-get update && apt-get install -y --no-install-recommends build-essential pkg-config nasm libclang-dev cmake \
    && rm -rf /var/lib/apt/lists/*
# The source packager supplies only allowlisted crate and application inputs.
COPY moderation/ moderation/
RUN CARGO_INCREMENTAL=0 cargo build --jobs "$CARGO_BUILD_JOBS" --release --locked --features server --bin moderation --manifest-path moderation/Cargo.toml

FROM debian:bookworm-slim
ARG SERVICE_BINARY
ARG SERVICE_NAME
ARG APP_ENV_PREFIX
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get upgrade -y \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 moderation \
    && useradd --uid 10001 --gid moderation --no-create-home moderation \
    && mkdir -p "/var/lib/$SERVICE_NAME" \
    && chown moderation:moderation "/var/lib/$SERVICE_NAME"
COPY --from=build /build/moderation/target/release/moderation /usr/local/bin/${SERVICE_BINARY}
COPY app-moderation.json /etc/moderation/app.json
COPY moderation/moderation/model-NOTICE.txt /usr/share/doc/moderation/model-NOTICE.txt
RUN printf '#!/bin/sh\nexport %s_MODERATION_DIR="${%s_MODERATION_DIR:-/var/lib/%s}"\nexec /usr/local/bin/%s --config /etc/moderation/app.json --env-prefix %s "$@"\n' \
    "$APP_ENV_PREFIX" "$APP_ENV_PREFIX" "$SERVICE_NAME" "$SERVICE_BINARY" "$APP_ENV_PREFIX" > /usr/local/bin/moderation-entrypoint \
    && chmod 0755 /usr/local/bin/moderation-entrypoint
USER 10001:10001
ENTRYPOINT ["moderation-entrypoint"]
CMD ["serve"]
