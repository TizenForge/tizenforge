#!/usr/bin/env bash
# TV tests for TizenForge Root bootstrap and removal. Run under tizenforge lock.
# Usage: tests/tv/root.sh verify    Check the TV state without changes.
#        tests/tv/root.sh full      Destructive first install, restart, SSH login, reboot, removal.
set -euo pipefail
: "${TV_HOST:?set TV_HOST}"
TV_ADDRESS=${TV_ADDRESS:-$TV_HOST}
tizenforge=${TIZENFORGE:-tizenforge}
state=${XDG_STATE_HOME:-$HOME/.local/state}/tizenforge/setup/$TV_ADDRESS.json
on_tv() { ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=10 "root@$TV_ADDRESS" "$@"; }
fail() { echo "FAIL: $*" >&2; exit 1; }

verify() {
    local uid status pid heartbeat fd ino
    uid=$(on_tv 'id -u')
    [[ $uid == 0 ]] || fail "SSH (Root) runs as uid $uid"
    status=$(on_tv 'cat /opt/usr/home/owner/share/tizenforge-root.status')
    pid=$(sed -n 's/^pid //p' <<<"$status")
    heartbeat=$(sed -n 's/^heartbeat //p' <<<"$status")
    [[ $(sed -n 's/^uid //p' <<<"$status") == 0 ]] || fail "status file has no uid 0"
    [[ -n $pid && -n $heartbeat ]] || fail "status file has no pid or heartbeat"
    sleep 6
    [[ $(on_tv 'sed -n "s/^heartbeat //p" /opt/usr/home/owner/share/tizenforge-root.status') != "$heartbeat" ]] ||
        fail "root service heartbeat did not change"
    on_tv 'test -S /run/tizenforge-root.sock' || fail "root socket is missing"
    on_tv "for fd in /proc/$pid/fd/*; do
        link=\$(readlink \"\$fd\")
        ino=\${link#socket:[}; ino=\${ino%]}
        [ \"\$ino\" != \"\$link\" ] || continue
        if awk -v i=\$ino '\$10 == i { found=1 } END { exit !found }' /proc/net/tcp /proc/net/tcp6; then
            echo \"TCP socket inode \$ino\"; exit 1
        fi
    done; echo no-tcp" | grep -q '^no-tcp' || fail "root service has a TCP socket"
    on_tv 'grep -q TIZENFORGE-ROOT-HOOK /opt/etc/parseinfo.sh' || fail "boot script marker is missing"
    on_tv 'vconftool get db/appfw/home_appid' | grep -q 'io.github.tizenforge.system.startup' ||
        fail "Startup is not the boot Home app"
    ssh-keygen -F "$TV_ADDRESS" | grep -q found || fail "known_hosts has no TV host key"
    [[ $(on_tv 'wc -l < /home/owner/apps_rw/io.github.tizenforge.sshd.root/data/authorized_keys') -ge 1 ]] ||
        fail "SSH (Root) has no authorized key"
    on_tv 'sqlite3 -readonly /opt/dbspace/.pkgmgr_parser.db "select app_onboot,app_autorestart from package_app_info where package=\"io.github.tizenforge.sshd.root\" and app_component=\"svcapp\""' |
        grep -qx 'true|true' || fail "SSH (Root) autostart is not enabled"
    if [[ -f $state ]]; then
        grep -q 'TizenForge Root is installed. The TV must restart' "$state" || fail "setup record has no first-run restart request"
        grep -q 'Root access works over SSH (Root)' "$state" || fail "setup record has no SSH (Root) check"
    fi
    "$tizenforge" check --root "$TV_ADDRESS" | tee /tmp/tizenforge-root-check.txt | grep -q 'passed       Root' ||
        fail "tizenforge check --root failed"
    TV_HOST=$TV_ADDRESS "$tizenforge" home get >/dev/null || fail "root command over SSH failed"
    "$tizenforge" teardown "$TV_ADDRESS" --dry-run | tee /tmp/tizenforge-root-teardown-plan.txt |
        grep -q 'the boot script of the TV' || fail "teardown plan restores no vendor boot script"
    grep -q -- '- TizenForge Root ' /tmp/tizenforge-root-teardown-plan.txt || fail "teardown plan removes no Root package"
    echo "root onion verify passed"
}

setup_args() {
    setup_cmd=(setup "$TV_ADDRESS" --with ssh-root --yes --on-failure stop)
    if [[ -n ${ROOT_FLAKE:-} ]]; then
        setup_cmd+=(--flake "root=$ROOT_FLAKE")
    fi
}

full() {
    echo "Removing the current TizenForge packages and boot script (destructive)"
    "$tizenforge" teardown "$TV_ADDRESS" --yes
    echo "First run installs TizenForge Root and writes the boot script"
    setup_args
    # Without a terminal on its input, setup ends before the restart.
    "$tizenforge" "${setup_cmd[@]}" 2>&1 < /dev/null | tee /tmp/tizenforge-root-first.txt || true
    grep -q 'Restart the TV now' /tmp/tizenforge-root-first.txt || fail "first run did not ask for a restart"
    echo "Restart the TV now. After it starts, run: $0 after-restart"
}

after_restart() {
    echo "Second run finishes root setup with the staged SSH key"
    setup_args
    "$tizenforge" "${setup_cmd[@]}"
    echo "Setup finished; reboot the TV to verify persistence"
    TV_HOST=$TV_ADDRESS "$tizenforge" power reboot
    sleep 30
    "$0" verify
    echo "Vendor boot script restore and teardown"
    "$tizenforge" teardown "$TV_ADDRESS" --dry-run >/dev/null
    echo "Run the full removal only when SSH (Root) works after the reboot: $0 remove"
}

remove() {
    "$tizenforge" teardown "$TV_ADDRESS" --yes
    echo "Root packages removed and the vendor boot script restored."
}

case "${1:-verify}" in
    verify) verify ;;
    full) full ;;
    after-restart) after_restart ;;
    remove) remove ;;
    *) echo "Usage: $0 [verify|full|after-restart|remove]" >&2; exit 2 ;;
esac
