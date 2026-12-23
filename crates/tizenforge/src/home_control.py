#!/usr/bin/env python3
"""Home helper for TizenForge. It reads and changes the Home app on the TV.

The arguments are `<out> get`, `<out> set <app id>` and `<out> set-boot <app id>`.
The result goes to the file `<out>` as one JSON object: `{"ok": true, "state": ...}`
or `{"ok": false, "error": "..."}`. The script needs the Python 3 package of
TizenForge SSH. `set` needs root access. `set-boot` writes only the boot keys,
which the owner user can write.
"""
import ctypes
import json
import os
import sys

HOME_KEY = b"db/appfw/home_appid"
STARTUP_KEY = b"db/appfw/startup_appid"
AUTO_KEY = b"db/menu/smart_hub/ontvsetting/auto_start"
COLD_BOOT_KEY = b"db/appfw/is_root_cold_boot"
# With 1, launch_root_app.sh of the TV starts the Home app early. Samsung Home needs this start, and a .NET app
# fails in it. With 2, app-boot-manager starts the Home app later.
COLD_BOOT_SAMSUNG = 1
COLD_BOOT_LATE = 2
SAMSUNG = "com.samsung.tv.csfs"
OPERATION_MAIN = b"http://tizen.org/appcontrol/operation/main"
NO_SUCH_APP = -17891327

LIBS = {}


class Failure(Exception):
    pass


def library(name):
    if name not in LIBS:
        try:
            LIBS[name] = ctypes.CDLL(name, mode=ctypes.RTLD_GLOBAL)
        except OSError as error:
            raise Failure(str(error))
    return LIBS[name]


def setup():
    # librt provides shm_open to libvconf in the standalone Python.
    for name in ("librt.so.1", "libglib-2.0.so.0", "libgobject-2.0.so.0"):
        try:
            ctypes.CDLL(name, mode=ctypes.RTLD_GLOBAL)
        except OSError:
            pass
    libc = library("libc.so.6")
    libc.free.argtypes = [ctypes.c_void_p]
    bundle = library("libbundle.so.0")
    bundle.bundle_create.restype = ctypes.c_void_p
    bundle.bundle_free.argtypes = [ctypes.c_void_p]
    bundle.bundle_free.restype = ctypes.c_int
    aul = library("libaul.so.0")
    aul.aul_svc_set_operation.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
    aul.aul_svc_set_operation.restype = ctypes.c_int
    aul.aul_get_default_app.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
    aul.aul_get_default_app.restype = ctypes.c_int
    operation = library("libcapi-appfw-app-operation-tv.so.0")
    operation.app_operation_set_current_app.argtypes = [ctypes.c_char_p, ctypes.c_char_p]
    operation.app_operation_set_current_app.restype = ctypes.c_int
    vconf = library("libvconf.so.0")
    vconf.vconf_get_str.argtypes = [ctypes.c_char_p]
    vconf.vconf_get_str.restype = ctypes.c_void_p
    vconf.vconf_set_str.argtypes = [ctypes.c_char_p, ctypes.c_char_p]
    vconf.vconf_set_str.restype = ctypes.c_int
    vconf.vconf_get_int.argtypes = [ctypes.c_char_p, ctypes.POINTER(ctypes.c_int)]
    vconf.vconf_get_int.restype = ctypes.c_int
    vconf.vconf_set_int.argtypes = [ctypes.c_char_p, ctypes.c_int]
    vconf.vconf_set_int.restype = ctypes.c_int
    manager = library("libcapi-appfw-app-manager.so.0")
    manager.app_manager_get_app_info.argtypes = [ctypes.c_char_p, ctypes.POINTER(ctypes.c_void_p)]
    manager.app_manager_get_app_info.restype = ctypes.c_int
    manager.app_info_destroy.argtypes = [ctypes.c_void_p]
    manager.app_info_destroy.restype = ctypes.c_int


def current_home():
    bundle = library("libbundle.so.0")
    aul = library("libaul.so.0")
    handle = bundle.bundle_create()
    if not handle:
        raise Failure("bundle_create failed")
    try:
        code = aul.aul_svc_set_operation(handle, OPERATION_MAIN)
        if code != 0:
            raise Failure(f"aul_svc_set_operation failed: {code}")
        app = ctypes.c_void_p()
        code = aul.aul_get_default_app(handle, ctypes.byref(app))
        if code != 0:
            raise Failure(f"aul_get_default_app failed: {code}")
        if not app.value:
            raise Failure("aul_get_default_app gave no app")
        try:
            text = ctypes.cast(app, ctypes.c_char_p).value or b""
            return text.decode("utf-8", "replace")
        finally:
            library("libc.so.6").free(app)
    finally:
        bundle.bundle_free(handle)


def read_string(key):
    value = library("libvconf.so.0").vconf_get_str(key)
    if not value:
        return None
    try:
        return (ctypes.cast(value, ctypes.c_char_p).value or b"").decode("utf-8", "replace")
    finally:
        library("libc.so.6").free(value)


def read_int(key):
    value = ctypes.c_int(0)
    if library("libvconf.so.0").vconf_get_int(key, ctypes.byref(value)) != 0:
        return None
    return value.value


def required_string(key):
    value = read_string(key)
    if value is None:
        raise Failure(f"cannot read {key.decode()}")
    return value


def required_int(key):
    value = read_int(key)
    if value is None:
        raise Failure(f"cannot read {key.decode()}")
    return value


def write_string(key, value):
    if library("libvconf.so.0").vconf_set_str(key, value.encode()) != 0:
        raise Failure(f"cannot write {key.decode()}")


def write_int(key, value):
    if library("libvconf.so.0").vconf_set_int(key, value) != 0:
        raise Failure(f"cannot write {key.decode()}")


def installed(application_id):
    manager = library("libcapi-appfw-app-manager.so.0")
    info = ctypes.c_void_p()
    code = manager.app_manager_get_app_info(application_id.encode(), ctypes.byref(info))
    if code == 0:
        if info.value:
            manager.app_info_destroy(info)
        return True
    if code == NO_SUCH_APP:
        return False
    raise Failure(f"cannot read the app list: {code}")


def read_state():
    return {
        "home": current_home(),
        "home_appid": read_string(HOME_KEY),
        "autostart": required_int(AUTO_KEY),
        "startup_appid": read_string(STARTUP_KEY),
        "cold_boot": required_int(COLD_BOOT_KEY),
    }


def capture():
    return {
        "home": current_home(),
        "home_appid": required_string(HOME_KEY),
        "autostart": required_int(AUTO_KEY),
        "cold_boot": required_int(COLD_BOOT_KEY),
    }


def capture_boot():
    return {
        "home_appid": required_string(HOME_KEY),
        "autostart": required_int(AUTO_KEY),
        "cold_boot": required_int(COLD_BOOT_KEY),
    }


def set_operation(application_id):
    code = library("libcapi-appfw-app-operation-tv.so.0").app_operation_set_current_app(
        OPERATION_MAIN, application_id.encode()
    )
    if code != 0:
        raise Failure(f"app_operation_set_current_app failed: {code}")
    now = current_home()
    if now != application_id:
        raise Failure(f"the Home app is {now} after the change to {application_id}")


def cold_boot_value(target):
    return COLD_BOOT_SAMSUNG if target == SAMSUNG else COLD_BOOT_LATE


def write_boot_keys(target):
    write_string(HOME_KEY, target)
    # With 0, the TV opens live TV at its start.
    write_int(AUTO_KEY, 1)
    write_int(COLD_BOOT_KEY, cold_boot_value(target))


def restore_boot(previous):
    write_string(HOME_KEY, previous["home_appid"])
    write_int(AUTO_KEY, previous["autostart"])
    write_int(COLD_BOOT_KEY, previous["cold_boot"])


def restore(previous):
    set_operation(previous["home"])
    restore_boot(previous)


def check_boot(target):
    home_appid = required_string(HOME_KEY)
    if home_appid != target:
        raise Failure(f"the home key is {home_appid} after the change to {target}")
    autostart = required_int(AUTO_KEY)
    if autostart != 1:
        raise Failure(f"autostart is {autostart} after the change to {target}")
    cold_boot = required_int(COLD_BOOT_KEY)
    if cold_boot != cold_boot_value(target):
        raise Failure(f"the cold boot key is {cold_boot} after the change to {target}")


def change_with_rollback(capture_state, restore_state, change):
    before = capture_state()
    try:
        return change()
    except Failure as error:
        try:
            now = capture_state()
        except Failure:
            now = None
        if now == before:
            raise error
        try:
            restore_state(before)
        except Failure as rollback:
            raise Failure(f"{error}; the rollback failed: {rollback}")
        raise error


def set_home_app(target):
    if os.geteuid() != 0:
        raise Failure("run as root")

    def change():
        if not installed(target):
            raise Failure(f"{target} is not installed")
        set_operation(target)
        write_boot_keys(target)
        check_boot(target)
        return read_state()

    return change_with_rollback(capture, restore, change)


def set_boot_keys(target):
    def change():
        if not installed(target):
            raise Failure(f"{target} is not installed")
        write_boot_keys(target)
        check_boot(target)
        return read_state()

    return change_with_rollback(capture_boot, restore_boot, change)


def run(args):
    if len(args) < 2:
        raise Failure("use: OUT get | OUT set APP | OUT set-boot APP")
    command = args[1]
    if command == "get" and len(args) == 2:
        setup()
        return read_state()
    if command == "set" and len(args) == 3:
        setup()
        return set_home_app(args[2])
    if command == "set-boot" and len(args) == 3:
        setup()
        return set_boot_keys(args[2])
    raise Failure("unknown command")


def main():
    args = sys.argv[1:]
    if not args:
        print("use: OUT get | OUT set APP | OUT set-boot APP", file=sys.stderr)
        return 2
    try:
        state = run(args)
        response = {"ok": True, "state": state}
    except Exception as error:
        response = {"ok": False, "error": str(error)}
    try:
        with open(args[0], "w", encoding="utf-8") as file:
            json.dump(response, file, separators=(",", ":"))
    except OSError as error:
        print(str(error), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
