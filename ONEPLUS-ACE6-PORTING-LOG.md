# 一加 ACE6 (ktm / PLQ110) 移植 skyward recovery

> **这是第一次移植尝试的记录**，写在设备还叫 `ktm` 的时候，镜像 `7f2d5f7c…` 早已作废。
> 它留下来是因为里面有几样东西现在的文档没有：Windows 构建链的三个补丁、
> 当时逐项列出却还没验证的清单、以及第一次刷入的步骤。
> 当前状态见 [ONEPLUS-ACE6.md](ONEPLUS-ACE6.md)。

## 产物

| 文件 | 说明 |
| --- | --- |
| `out\skyward-ktm.img` | **可直接刷的 recovery 镜像**，大小 104857600 字节（正好等于 recovery 分区），SHA-256 `7f2d5f7c76213aaac5d959c5049bd63ad1378716aa82aa2266b41b120e52511b` |
| `skyward\devices\ktm.toml` | 设备描述：`skyward-pack` 认可的那种 |
| `out\stock-list.txt` | 原厂 recovery ramdisk 的 1071 个条目，排错时对照用 |
| `out\ktm-list.txt` | 打包后 ramdisk 的 1083 个条目 |
| `patches\windows-host.patch` | 让上游在 Windows 上编得动的最小改动（2 个文件、52 行） |

原厂镜像来自你给的 `C:\Users\28261\Downloads\recovery_a.img`（ColorOS 17，header v4、kernel 0 字节、52 MB legacy-lz4 ramdisk、带 AVB footer）。

## skyward 是怎么「移植」的

它不是 TWRP 那种 recovery，没有 devices 树、BoardConfig，也不编内核和 AOSP。它拿**原厂 recovery 分区的整镜像**，解开 ramdisk，原厂 init / adbd / SELinux 策略 / lib64 全留着，只把 `/system/bin/recovery` 换成自己那个 Rust 服务，再加：

- `system/bin/{7za,avbctl,resetprop,unzip,zstd}` → 五个指向 `recovery` 的符号链接（刷机脚本要用）
- `skyward/system-init`（双系统用，静态链接）
- `skyward/device.toml`、`skyward/MiSansVF.ttf`、`skyward/KirkMono-Regular.ttf`、`skyward/KirkMono-OFL.txt`
- `system/etc/task_profiles.json`、`system/etc/init/skyward-mtp.rc`
- `prop.default`：删掉 `ro.build.version.release` / `ro.build.version.security_patch` / `ro.vendor.build.security_patch` 三行（由 recovery 从已装系统里读回来，解密时 secure world 要对版本），追加 `ro.secure=0`、`ro.adb.secure=0`、`ro.debuggable=1`、`ro.ota.allow_downgrade=true`

然后按原分区大小补一个**未签名**的 AVB footer。所以「移植」的工作量 99% 在写 `devices/ktm.toml`，剩下 1% 是打包。

## 这台 Windows 机器上的构建链

沙箱和网络有三处坑，都已经绕开并写进脚本：

1. **不能写 `C:\Users\28261\.cargo`** → `CARGO_HOME` / `RUSTUP_HOME` 都放在 `tools\` 下。
2. **MSVC 链接器写不了系统临时目录**（LNK1104）→ 脚本把 `TMP`/`TEMP` 指到 `out\tmp`。
3. **schannel 拿不到 TLS 凭证**（`SEC_E_NO_CREDENTIALS`）：`curl.exe`、`Invoke-WebRequest`、git 默认后端全挂。可用的是 python 自带 OpenSSL 和 `git -c http.sslBackend=openssl`。cargo 自己是 rustls，crates.io 正常。

已装好（都在 `tools\` 内，没污染系统）：

```
rustc/cargo 1.100.0  (rust-toolchain.toml 指定的版本，含 aarch64-linux-android target)
Android NDK r29      29.0.14206865
platform-tools       adb / fastboot
```

## 为在 Windows 上构建所做的三件事

**1. 打包器换成了 `ktm-pack\`（自写，本机能跑）**

上游的 `skyward-pack` 在主机端依赖 `skyward-programs → skyward-sys`，那里面是 `libc::pipe`/`read`/`mknod` 这类深度 Unix 调用（29 个错误），补丁会变成无底洞。而打包这一步其实只需要「把文件塞进 cpio + 补 AVB footer」，不碰手机上的任何东西。

所以 `ktm-pack\src\main.rs` 只保留上游 `Recovery` 子命令的逻辑，**逐行照抄**（含 `avb.rs`、`task_profiles.json`、`mtp.rc`），另外附送 `list` / `cat` 两个排查命令。它依赖上游的 `skyward-bootimg` 和 `skyward-config`，所以打包行为与上游一致。

**2. 上游两处最小改动**（`patches\windows-host.patch`，52 行，Android 侧行为不变）

- `skyward-bootimg/src/ramdisk.rs`：`unpack`/`set_time`/`c_path` 和三个 `os::unix` 导入加 `#[cfg(unix)]`，非 Unix host 给个 stub。打包器只读写 archive 条目，不解包成文件。
  - 另外：`encode()` 现在先看主机上有没有 `lz4` 工具，没有就用进程内的 `lz4_legacy`（同一个 legacy 帧格式，原厂镜像本身就是这种帧）。这台机器上 GitHub 的 release 下载和 clone 都不稳定，所以走进程内路径——代价是压缩率低一些（ramdisk 86.4 MB，原厂 54.7 MB），仍然塞得进 100 MB 分区。
- `skyward-config/src/lib.rs`：`is_absolute()` 换成 `has_root()`。配置里的路径都是 Android 路径（`/data/vendor/diag`），在 Windows 上 `is_absolute()` 返回 false，会让**任何**带 `[wipe] logs` 的配置校验失败——这是上游的真 bug，不是本地将就。

**3. `build-ktm.ps1` 一键完成**：编三个程序（arm64 服务、静态 system-init、主机打包器）→ 校验 → 打包 → 打印 sha256 和刷机命令。

## 镜像已经验过的部分

| 检查 | 结果 |
| --- | --- |
| 文件大小 | 104857600 字节，与原 recovery 分区一致 |
| boot header | v4，kernel 0 字节 |
| ramdisk 压缩帧 | `02 21 4c 18`（legacy LZ4，内核 initramfs 只认这个） |
| ramdisk 条目 | 1083 = 原厂 1071 + 12 项新增，原厂文件一个没丢 |
| `system/bin/recovery` | 8 836 048 字节，ELF64 **aarch64**，SHA-256 与构建产物逐字节相同 |
| 五个命令链接 | `120755` 符号链接，目标 `recovery` |
| `skyward/system-init` | 1 041 240 字节，aarch64，**无 PT_INTERP**（真静态） |
| `skyward/device.toml` | 与 `skyward\devices\ktm.toml` 逐字节相同 |
| `prop.default` | 三行 build version 已删，四行已追加（27364 字节） |
| AVB footer | `AVBf` v1.0 在最后 64 字节，`original_image_size` 86 441 984，vbmeta 在 86 441 984（512 字节，`AVB0` 开头），其后到 footer 全零 |

## 刷入

手机解锁 BL，关机，按住 **音量下 + 电源** 进 fastboot：

```powershell
tools\platform-tools\fastboot.exe flash recovery out\skyward-ktm.img
tools\platform-tools\fastboot.exe reboot recovery
```

**回退（随时可回原厂，这是安全网）**

```powershell
tools\platform-tools\fastboot.exe flash recovery C:\Users\28261\Downloads\recovery_a.img
```

两个注意点：

- 镜像的 AVB footer 是**未签名**的。解锁状态下不校验，能刷能起；**别把 BL 重新锁上**。
- 备份 `recovery_b.img`（另一个 slot），切 slot 之后要用。

## ktm.toml：哪些已经落到证据上，哪些还要你上机确认

| 字段 | 值 | 依据 |
| --- | --- | --- |
| `codename`/`brand`/`model`/`ab`/`soc` | ktm / OnePlus / OnePlus Ace 6 / true / SD 8 Elite | 官方规格 + LineageOS wiki（PLQ110） |
| `display.width/height` | 1272 × 2800 | 官方规格 |
| `display.diagonal` | 6.83 | 官方规格 |
| `partitions.mounted` | `persist` | **原厂 `system/etc/recovery.fstab`**：`/dev/block/bootdevice/by-name/persist → /persist ext4` |
| `firmware.partition` | `modem` | **同一份 fstab**：`by-name/modem → /vendor/firmware_mnt vfat ro` |
| `backup.efs` | `modem_st1, modem_st2, oppostanvbk, oppodycnvbk, persist` | **同一份 fstab**（ColorOS 的基带分区叫 `modem_st*`，不是 AOSP 的 `modemst*`） |
| `modules.sources` | vendor_boot / vendor_dlkm / vendor / system_dlkm | ColorOS 的模块分布 |
| `os_version_prop` | `ro.build.version.oplusrom` | TODO：`getprop \| findstr oplusrom` |
| `display.density` | 480（猜） | TODO：`adb shell wm density` |
| `display.corner_radius` | 120（猜） | TODO：无公开值，按观感微调 |
| `modules.load` | `oplus_bsp_synaptics_tcm2`（猜 TP 型号） | TODO：`ls /vendor/lib/modules \| findstr -i tp`；现有依据是 OrangeFox 树里 `TW_INPUT_BLACKLIST=hbtp_vm`（Synaptics TCM 的特征） |
| `wlan.*` | **留空** | 需要 vendor 分区里的模块名和 init 脚本，OTA 或实机才有 |
| `haptics` | **留空** | OPPO 多半是 Awinic，不是 qcom-hv-haptics |
| `backup.data_skipped` / `wipe.logs` | 暂按 ColorOS 常见目录 | TODO：实机 `ls /data/vendor` |
| `[[service]]` | 留空 | 需要 `/vendor/etc/init/*.rc` |

留空的字段不影响刷入和开机，只影响对应功能（没 Wi-Fi、没震动）。**填错 `modules.load` 的唯一后果是触屏点不动**，画面照样出来。

## 上机后的验证顺序

1. **亮不亮**：`fastboot reboot recovery` 后能看到 skyward 主界面 → 内核、framebuffer、ramdisk 都对。
2. **触摸**：能点进设置 → 触屏模块名对了。点不动就改 `modules.load`（只需 `-SkipTargets` 重打包）。
3. **adb**：`adb devices` 有设备、`adb shell` 直接是 root → `prop.default` 注入生效。
4. **解密**：设置里输锁屏密码能挂 /data（原厂 fstab 用的是 FBEv2 + wrappedkey_v0 + `/metadata/vold/metadata_encryption`，与 skyward 支持的一致）。
5. **刷 zip / 备份恢复 / Wi-Fi / 震动 / MTP** 依次。

把这几样回传给我，我再把 `ktm.toml` 的 TODO 全部落实：

```powershell
$a = 'tools\platform-tools\adb.exe'
& $a shell "getprop | grep -iE 'oplusrom|display.id'"
& $a shell "wm density"
& $a shell "ls /vendor/lib/modules | grep -iE 'tp_|touch|qca|cld3|haptic'"
& $a shell "cat /vendor/etc/init/*.rc" > out\vendor-init.txt
& $a shell "ls /sys/class | grep -iE 'haptic|touch'"
& $a shell "ls /data/vendor"
```

## 待办

- [x] Rust + NDK + 工具链（全在 `tools\`）
- [x] `devices\ktm.toml` 第一版（分区/固件段已有 fstab 佐证）
- [x] `ktm-pack` Windows 原生打包器
- [x] 打出 100 MB 的 `out\skyward-ktm.img` 并逐项验证结构
- [ ] **你刷入并回传结果**（这台机器上现在接着的是一台旧的 X30Pro，不是 ACE6）
- [ ] 按实机数据落实 `modules.load` / `wlan` / `haptics` / `density`
- [ ] 补 `[stock]` 段（`PLQ110_17.x` 全量包直链 + recovery 分区 SHA-256），这样不依赖你手上的 img
- [ ] 给上游提 PR：`devices/ktm.toml` + README 两个表格各加一行 + `patches\windows-host.patch`

## 重新构建

```powershell
cd C:\Users\28261\Documents\deepseek-harness\default-workspace
.\build-ktm.ps1 -Stock C:\Users\28261\Downloads\recovery_a.img          # 全量
.\build-ktm.ps1 -SkipTargets -Stock C:\Users\28261\Downloads\recovery_a.img   # 只改配置时重打包
```

`scripts\install-toolchain.ps1` 可在新机器上重建整套工具链。

