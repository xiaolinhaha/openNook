# 应用管理 (App Manager) Implementation Plan

> **Goal:** Implement the "App Manager / 后台进程守护" tab in openNook matching the Stitch design. Captures all user-level applications (regular windowed apps, menu-bar accessory apps, and user daemons), filters out system-level daemons, and provides right-click force quit (SIGKILL / SIGTERM) functionality.

---

### Task 1: Create the App Manager Mod
**Files:**
- Create: `crates/nook/mods/app-manager/mod.json`
- Create: `crates/nook/mods/app-manager/main.js`
- Create: `crates/nook/mods/app-manager/scan.py` (High-efficiency macOS process & app probe)

- [ ] **Step 1: Write mod.json with title "应用管理", icon "list", description**
- [ ] **Step 2: Write scan.py to probe NSRunningApplication + ps info, categorizing regular vs accessory vs background**
- [ ] **Step 3: Write main.js with full UI matching Stitch design (tabs, search, app cards, context menu, kill action)**
- [ ] **Step 4: Sync to `~/.config/opennook/mods/app-manager/` for instant live reload**

---

### Task 2: Configure Layout and Island Tab
**Files:**
- Modify: `crates/nook/home/layout.json`
- Modify: `~/.config/opennook/layout.json`
- Modify: `crates/nook/src/island.rs` (ensure app-manager tab button has icon and selection behavior)

- [ ] **Step 1: Add "app-manager" to expanded list in layout.json**
- [ ] **Step 2: Update island.rs tab rendering if needed**
- [ ] **Step 3: Verify live openNook reload and logs**

---

### Task 3: Build Verification & Testing
**Files:**
- Test mod syntax: run mod check or node syntax validation
- Test process scanning: verify Clash Verge, WeChat, Chrome, etc. are properly captured
- Test kill action: ensure SIGKILL terminates target process

- [ ] **Step 1: Test scan script output on macOS**
- [ ] **Step 2: Check openNook logs for zero JS runtime errors**
- [ ] **Step 3: Verify the new tab in openNook UI**
