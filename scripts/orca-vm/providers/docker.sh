# shellcheck shell=bash
# shellcheck disable=SC2154 # common.sh defines the shared variables
# A container on this machine, reached over SSH on a loopback port. Free, but it
# shares this machine's CPU, memory and disk. A layer's image is
# orca-rust-motion-<layer>.

p_preflight() {
  need docker
  docker info >/dev/null 2>&1 || die "Docker is not running (OrbStack: orbctl start)"
}

p_image_exists() { docker image inspect "$NAME_PREFIX-$1" >/dev/null 2>&1; } # LAYER

p_image_delete() { docker image rm "$NAME_PREFIX-$1" >/dev/null; } # LAYER

p_exists() { docker container inspect "$1" >/dev/null 2>&1; }

p_create() { # NAME LAYER
  docker run -d --name "$1" --label owner=orca-rust-motion \
    --cpus "${RUST_MOTION_ENV_CPUS:-4}" --memory "${RUST_MOTION_ENV_MEMORY:-8g}" \
    -p 127.0.0.1::22 -e "ORCA_SSH_PUBLIC_KEY=$(cat "$SSH_KEY.pub")" \
    "$NAME_PREFIX-$2" >/dev/null
}

p_start() { docker start "$1" >/dev/null; }

p_stop() { docker stop "$1" >/dev/null; }

p_delete() {
  p_exists "$1" || return 0
  [ "$(docker container inspect -f '{{index .Config.Labels "owner"}}' "$1")" = orca-rust-motion ] ||
    die "container $1 is not labelled owner=orca-rust-motion; leaving it alone"
  docker rm -f "$1" >/dev/null
}

# Trust the container's host key, read with docker exec, and wait for sshd.
p_connect() {
  local port hostkey="" i=0
  port=$(docker port "$1" 22/tcp | head -n1 | sed 's/.*://')
  [ -n "$port" ] || die "$1 publishes no SSH port; see: docker logs $1"
  while [ -z "$hostkey" ]; do
    [ "$i" -lt 30 ] || die "$1 has no host key; see: docker logs $1"
    hostkey=$(docker exec "$1" cat /etc/ssh/ssh_host_ed25519_key.pub 2>/dev/null | cut -d' ' -f1,2 || true)
    [ -n "$hostkey" ] || sleep 1
    i=$((i + 1))
  done
  ENV_HOST=127.0.0.1
  ENV_PORT=$port
  trust_host "$ENV_HOST" "$ENV_PORT" "$hostkey"
  wait_for_ssh "$ENV_HOST" "$ENV_PORT"
}

p_build_base() {
  docker build --pull -t "$NAME_PREFIX-base" -f "$SCRIPT_DIR/docker/Dockerfile" "$SCRIPT_DIR"
}

# Save container NAME as a layer's image. Its host keys must not be shared by
# the containers made from it: the entrypoint makes new ones.
p_capture() { # NAME LAYER
  docker exec "$1" sh -c 'rm -f /etc/ssh/ssh_host_* /home/orca/.ssh/authorized_keys'
  docker commit --change 'ENTRYPOINT ["/usr/local/bin/orca-docker-ssh-entrypoint"]' \
    "$1" "$NAME_PREFIX-$2" >/dev/null
}
