#!/usr/bin/env bash
# Run by hand, never by orca.yaml: build the images workspaces boot from. On a
# cloud provider, building creates billed resources.
#   image.sh PROVIDER build        toolchain layer (provision.sh); no credential
#   image.sh PROVIDER auth         start a machine to sign Antigravity in on
#   image.sh PROVIDER auth-commit  after signing in, save it as the sign-in layer
#   image.sh PROVIDER status       which layers exist
#   image.sh PROVIDER abort        delete half-done builders
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=scripts/orca-vm/common.sh
. "$SCRIPT_DIR/common.sh"

usage="usage: $0 docker|azure|gcp|vultr build|auth|auth-commit|status|abort"
[ $# -eq 2 ] || die "$usage"

# A cloud provider builds the base image on a temporary VM; docker.sh replaces
# this function.
p_build_base() {
  ! p_exists "$BUILD_NAME" || die "$BUILD_NAME exists; delete it: $0 $PROVIDER abort"
  trap '(p_delete "$BUILD_NAME") || log "could not delete $BUILD_NAME; delete it by hand"' EXIT
  p_create "$BUILD_NAME" ubuntu
  p_connect "$BUILD_NAME"
  remote_ssh "$ENV_HOST" "$ENV_PORT" 'mkdir -p /tmp/orca-provision'
  scp -q -i "$SSH_KEY" -P "$ENV_PORT" -o IdentitiesOnly=yes -o BatchMode=yes \
    -o StrictHostKeyChecking=yes "$SCRIPT_DIR/provision.sh" "$SCRIPT_DIR/orca-git-ssh" \
    "$ENV_USER@$ENV_HOST:/tmp/orca-provision/"
  remote_ssh "$ENV_HOST" "$ENV_PORT" "sudo bash /tmp/orca-provision/provision.sh $ENV_USER vm"
  p_capture "$BUILD_NAME" base
  p_delete "$BUILD_NAME"
  trap - EXIT
  forget_host "$ENV_HOST" "$ENV_PORT"
}

load_provider "$1"
need jq
need ssh
need curl

case "$2" in
  build)
    p_preflight
    ensure_key
    p_build_base
    # A sign-in layer built on the previous base would hide the new one.
    if p_image_exists auth; then
      p_image_delete auth
      log "removed the old sign-in layer; make it again: $0 $PROVIDER auth"
    fi
    log "saved the base image"
    ;;
  auth)
    p_preflight
    ensure_key
    p_image_exists base || die "no base image; build it: $0 $PROVIDER build"
    ! p_exists "$AUTH_NAME" || die "$AUTH_NAME exists; finish with '$0 $PROVIDER auth-commit' or abort"
    p_create "$AUTH_NAME" base
    p_connect "$AUTH_NAME"
    log "sign Antigravity in from your own terminal, open the URL it prints and paste the code:"
    echo "  ssh -t -i $SSH_KEY -p $ENV_PORT -o IdentitiesOnly=yes $ENV_USER@$ENV_HOST agy login --no-browser"
    log "then run: $0 $PROVIDER auth-commit"
    ;;
  auth-commit)
    p_preflight
    ensure_key
    p_exists "$AUTH_NAME" || die "$AUTH_NAME does not exist; start with: $0 $PROVIDER auth"
    p_connect "$AUTH_NAME"
    remote_ssh "$ENV_HOST" "$ENV_PORT" 'agy login --status' ||
      die "Antigravity is not signed in on $AUTH_NAME; sign in, then run auth-commit again"
    p_capture "$AUTH_NAME" auth
    p_delete "$AUTH_NAME"
    forget_host "$ENV_HOST" "$ENV_PORT"
    log "saved the sign-in layer"
    ;;
  status)
    p_preflight
    for layer in base auth; do
      if p_image_exists "$layer"; then echo "$layer: present"; else echo "$layer: missing"; fi
    done
    ;;
  abort)
    p_preflight
    for builder in "$BUILD_NAME" "$AUTH_NAME"; do
      if p_exists "$builder"; then
        p_delete "$builder"
        log "deleted $builder"
      fi
    done
    ;;
  *) die "$usage" ;;
esac
