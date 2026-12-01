# Build with the repository root as the Docker context:
# docker build -f crates/tokenwhor-server/Dockerfile -t tokenwhor-server .
FROM rust:1.89-bookworm AS build
WORKDIR /workspace
COPY . .
RUN cargo build --locked --release --package tokenwhor-server

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /workspace/target/release/tokenwhor-server /usr/local/bin/tokenwhor-server
ENV BIND=0.0.0.0 PORT=8080
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/tokenwhor-server"]
