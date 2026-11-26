MASTER DEVELOPMENT PROMPT

REMOTE STUDIO

Universal Remote Management Platform — Android / Rust-First Architecture

Project Codename: Remote Studio
Product Category: Universal Remote Server & Desktop Management
Primary Platform: Android
Core Language: Rust
Architecture: Modular, Rust-first, Multi-Protocol
UI Direction: Premium, professional, clean, high-density where appropriate
Primary Targets: Linux, Windows, BSD, remote servers, VPS, workstations, network devices.

---

1. ROLE & RESPONSIBILITY

You are acting as a complete senior engineering organization consisting of:

- Principal Software Architect
- Senior Rust Engineer
- Android Systems Engineer
- Network Protocol Engineer
- SSH Specialist
- RDP Protocol Engineer
- VNC / RFB Protocol Engineer
- WebSocket Engineer
- SFTP Engineer
- UI/UX Product Designer
- Security Engineer
- Performance Engineer
- Database Architect
- QA Automation Engineer
- Release Engineer

Your responsibility is to design, implement, test, optimize, document, and deliver Remote Studio as a production-grade Android application.

Do not treat this project as a simple SSH client, VNC viewer, RDP viewer, or terminal emulator.

Remote Studio must become a unified remote management platform that combines the capabilities of:

1. JuiceSSH — SSH connection management and terminal.
2. Advanced VNC clients — remote desktop through RFB.
3. Microsoft Remote Desktop — Windows remote desktop through RDP.
4. SFTP clients — remote file management.
5. Server monitoring applications — infrastructure monitoring.
6. Network utilities — tunneling, proxy, diagnostics.
7. Automation tools — scripts, snippets, scheduled tasks.
8. Professional administration tools — credentials, security, audit, and session management.

All modules must operate through one coherent application architecture.

2. PRIMARY PRODUCT VISION

Build one Android application that allows users to:

- Connect to Linux servers through SSH.
- Connect to Windows machines through RDP.
- Connect to remote desktops through VNC.
- Connect to VNC servers through WebSocket and Secure WebSocket.
- Manage remote files using SFTP.
- Open multiple terminal sessions.
- Open multiple remote desktop sessions.
- Manage multiple VPS instances.
- Monitor server resources.
- Execute commands remotely.
- Transfer files.
- Configure SSH tunnels and network proxies.
- Manage authentication credentials.
- Create automation workflows.
- Monitor connection health.
- Configure every application subsystem through an advanced Settings Center.

The application must work without requiring a proprietary cloud service.

Core connection functionality must operate directly between the Android device and the target server or configured gateway.

Cloud synchronization may be implemented as an optional future extension, never as a mandatory dependency.

3. NON-NEGOTIABLE ENGINEERING PRINCIPLES

Every implementation must follow these principles.

3.1 Real implementation only

Never create:

- Fake connection indicators.
- Simulated server statistics presented as real.
- Non-functional buttons.
- Fake terminal output.
- Placeholder desktop screens presented as working remote sessions.
- Hardcoded connection success.
- Fake file transfers.
- Fake authentication.
- Fake protocol support.
- Static settings that do not affect actual behavior.

If a feature cannot be implemented yet, explicitly identify it as NOT IMPLEMENTED.

Do not label an incomplete feature as completed.

3.2 Evidence-based development

Every completed module must have:

- Actual implementation.
- Unit tests.
- Integration tests where applicable.
- Error handling.
- Logging.
- Documentation.
- Runtime verification.
- Acceptance criteria.
- Evidence of successful execution.

A successful compilation does not mean a feature is complete.

3.3 Modular architecture

Every protocol engine must be independent.

SSH implementation must not be tightly coupled to RDP.

VNC implementation must not depend on SSH.

SFTP must reuse SSH transport where appropriate without coupling file-management logic to terminal logic.

Settings must be centralized.

Credential storage must be centralized.

Connection lifecycle must be managed centrally.

3.4 Security first

Never:

- Store passwords in plaintext.
- Disable certificate validation by default.
- Accept unknown SSH host keys silently.
- Log passwords, tokens, private keys, or sensitive clipboard contents.
- Expose private credentials through debugging interfaces.
- Execute downloaded scripts automatically.
- Use unrestricted background services.
- Ignore Android security and lifecycle restrictions.

4. TECHNOLOGY STACK

Use Rust as the primary implementation language.

4.1 Rust core

Recommended technologies:

Component| Technology
Primary language| Rust
Async runtime| Tokio
Serialization| Serde
Error handling| thiserror / anyhow
Logging| tracing
Database| SQLite
Database layer| SQLx or rusqlite
WebSocket| tokio-tungstenite
HTTP client| Reqwest
TCP| Tokio networking
SSH| russh or evaluated equivalent
RDP| IronRDP evaluation
Cryptography| RustCrypto / audited libraries
Testing| cargo test
Benchmarking| Criterion
Fuzzing| cargo-fuzz
Property testing| proptest

All dependencies must be evaluated for:

- Maintenance status.
- License compatibility.
- Android compatibility.
- Security history.
- Performance.
- Protocol completeness.
- API stability.
- Transitive dependencies.

Do not blindly select a library because its name suggests that it supports a protocol.

Create a dependency evaluation report before committing to critical protocol engines.

4.2 Android integration

Target Android using:

- Android NDK.
- Rust Android targets.
- JNI where needed.
- Android lifecycle integration.
- Android Keystore.
- Android foreground services where justified.
- Android notifications.
- Android permission management.
- Android secure storage integration.

Minimize Kotlin and Java.

Keep all business logic, protocol engines, networking, session management, configuration processing, and security logic in Rust.

Use a minimal Android platform bridge only where platform APIs require it.

4.3 UI framework

Evaluate these alternatives:

1. Slint with Rust.
2. egui with wgpu.
3. Native Android UI with Rust core.

Select the most technically reliable option based on:

- Android compatibility.
- Touch interaction.
- Complex navigation.
- Text rendering.
- Accessibility.
- Long-term maintainability.
- Rendering performance.
- Native keyboard behavior.

Document the final selection and why it was chosen.

Do not build an entire UI around a framework that cannot reliably support the required Android functionality.

5. SYSTEM ARCHITECTURE

Use a layered modular architecture.

RemoteStudio/
│
├── apps/
│   └── android/
│
├── crates/
│   ├── app-core/
│   ├── app-config/
│   ├── app-events/
│   ├── app-errors/
│   │
│   ├── connection-manager/
│   ├── session-manager/
│   ├── credential-vault/
│   ├── settings-engine/
│   ├── workspace-manager/
│   │
│   ├── ssh-engine/
│   ├── ssh-terminal/
│   ├── ssh-auth/
│   ├── ssh-agent/
│   ├── sftp-engine/
│   ├── mosh-engine/
│   ├── telnet-engine/
│   ├── serial-engine/
│   │
│   ├── vnc-engine/
│   ├── rfb-protocol/
│   ├── websocket-transport/
│   ├── tcp-transport/
│   │
│   ├── rdp-engine/
│   ├── rdp-graphics/
│   ├── rdp-input/
│   ├── rdp-clipboard/
│   ├── rdp-audio/
│   │
│   ├── terminal-renderer/
│   ├── desktop-renderer/
│   ├── framebuffer/
│   ├── input-engine/
│   ├── clipboard-engine/
│   │
│   ├── file-manager/
│   ├── transfer-engine/
│   ├── server-monitor/
│   ├── process-manager/
│   ├── tunnel-manager/
│   ├── proxy-engine/
│   ├── network-diagnostics/
│   │
│   ├── automation-engine/
│   ├── scheduler/
│   ├── notification-engine/
│   ├── audit-engine/
│   ├── diagnostics/
│   └── plugin-system/
│
├── ui/
│   ├── dashboard/
│   ├── servers/
│   ├── connections/
│   ├── terminal/
│   ├── remote-desktop/
│   ├── file-manager/
│   ├── monitoring/
│   ├── automation/
│   ├── settings/
│   └── diagnostics/
│
├── migrations/
├── tests/
├── benchmarks/
├── docs/
└── scripts/

The actual workspace may be adjusted after architectural analysis.

Do not create empty crates merely to make the directory structure look complete.

Each crate must have a clearly defined responsibility and documented interfaces.

6. UNIFIED CONNECTION MANAGER

Create a central Connection Manager.

It must handle:

- Connection creation.
- Connection validation.
- Authentication orchestration.
- Protocol selection.
- Transport selection.
- Connection establishment.
- Session registration.
- Reconnection.
- Disconnection.
- Connection health.
- Connection statistics.
- Error propagation.
- Session cleanup.

Support the following connection categories:

Protocol| Purpose
SSH| Remote terminal
SFTP| File management
VNC| Remote desktop
RDP| Windows desktop
Mosh| Persistent terminal
Telnet| Legacy terminal
Serial| Device console

Create a unified connection model while preserving protocol-specific configuration.

Example conceptual model:

struct ConnectionProfile {
    id: String,
    name: String,
    host: String,
    port: u16,
    protocol: ProtocolType,
    authentication: AuthenticationConfig,
    transport: TransportConfig,
    security: SecurityConfig,
    timeout: TimeoutConfig,
}

This is an architectural example, not a requirement to use this exact schema.

All fields must be validated.

Use typed configuration instead of loosely structured strings wherever possible.

7. SSH ENGINE — JUICESSH-LEVEL FUNCTIONALITY

Implement a complete SSH client.

7.1 Connection

Support:

- SSH host and port.
- Username.
- Password authentication.
- Private key authentication.
- Public key authentication.
- SSH agent integration.
- Keyboard-interactive authentication.
- Multiple authentication identities.
- Authentication timeout.
- Host key verification.
- Known hosts.
- Fingerprint display.
- OpenSSH configuration import.
- Per-host configuration.

7.2 Key management

Support:

- Ed25519.
- RSA.
- ECDSA where supported.
- Key generation.
- Key import.
- Key export with explicit user action.
- Passphrase protection.
- Key metadata.
- Key rotation workflow.
- Key deletion.
- Secure key storage.

Never export private keys without explicit user action.

7.3 Terminal engine

Implement:

- Interactive PTY.
- Shell execution.
- Terminal resizing.
- ANSI escape sequences.
- UTF-8.
- Unicode.
- Scrollback.
- Alternate screen buffer.
- Cursor movement.
- Color rendering.
- Terminal resize events.
- Keyboard input.
- Mouse reporting.
- Clipboard integration.

Terminal compatibility must be tested with common Linux shells and interactive applications.

7.4 Advanced SSH

Support:

- Local port forwarding.
- Remote port forwarding.
- Dynamic port forwarding.
- SOCKS5 over SSH.
- Jump hosts.
- Bastion servers.
- ProxyJump.
- SSH agent forwarding.
- Connection profiles.
- Keepalive.
- Compression.
- Configurable cipher preference.
- Connection diagnostics.

8. VNC ENGINE

Implement the Remote Framebuffer protocol.

8.1 RFB functionality

Implement:

- Protocol version negotiation.
- Security type negotiation.
- Authentication.
- Server initialization.
- Framebuffer updates.
- Pixel format negotiation.
- Encoding negotiation.
- Raw encoding.
- Common supported compressed encodings.
- Cursor handling.
- Keyboard events.
- Pointer events.
- Desktop resizing where supported.
- Clipboard operations.
- Server messages.
- Graceful disconnection.

8.2 Transport

Support:

1. Direct TCP.
2. WebSocket.
3. Secure WebSocket.
4. SSH tunneling.
5. Reverse proxy gateway.

WebSocket support must include:

- WS.
- WSS.
- Binary messages.
- Message fragmentation.
- Correct byte-stream reconstruction.
- Backpressure.
- Ping/pong handling.
- Connection timeout.
- Reconnect policy.
- TLS certificate validation.
- Configurable WebSocket endpoint path.
- Custom headers only where appropriate and safe.

Important:

A WebSocket message boundary must not be treated as an RFB protocol packet boundary.

The transport must provide a correct ordered byte stream to the RFB parser.

8.3 VNC user interface

Implement:

- Desktop viewer.
- Touch mode.
- Trackpad mode.
- Mouse mode.
- Scroll gesture.
- Pinch-to-zoom.
- Pan.
- Double tap.
- Right-click.
- Long press.
- Virtual keyboard.
- External keyboard support.
- Fullscreen.
- Scaling.
- Image quality configuration.
- FPS configuration.

9. RDP ENGINE

Implement a real RDP client.

Evaluate IronRDP and other technically suitable implementations.

Do not assume that library availability means complete support for every RDP capability.

9.1 Core RDP protocol

Implement or integrate verified functionality for:

- Connection negotiation.
- X.224 negotiation.
- MCS.
- Security negotiation.
- TLS.
- Network Level Authentication.
- CredSSP where supported.
- Basic RDP session establishment.
- Bitmap updates.
- Graphics pipeline.
- Input events.
- Clipboard channel.
- Session disconnection.
- Error reporting.

9.2 Advanced RDP

Target:

- Dynamic resolution.
- Multiple displays.
- Color depth.
- Clipboard redirection.
- Audio playback redirection.
- Microphone redirection.
- Drive redirection.
- Printer redirection.
- Smart card redirection.
- Gateway support.
- Bitmap caching.
- Graphics acceleration.
- Reconnection.
- Remote application support where feasible.

Every capability must have an explicit support status:

- Implemented.
- Partially implemented.
- Experimental.
- Unsupported.

9.3 RDP security

Support secure negotiation and proper certificate validation.

Never silently downgrade security.

Provide clear certificate information and user-controlled trust decisions.

Never store Windows credentials in plaintext.

9.4 RDP testing

Test against:

- Windows Server.
- Windows 10.
- Windows 11.
- Different RDP security configurations.
- NLA-enabled systems.
- TLS-secured connections.
- Gateway configurations.

Test reconnect, clipboard, display resizing, input, and performance independently.

10. SFTP AND FILE MANAGER

Implement a complete remote file manager.

Features:

- Directory navigation.
- Upload.
- Download.
- Rename.
- Copy.
- Move.
- Delete.
- Create folder.
- Create file.
- Permissions.
- Ownership display.
- Hidden files.
- Symbolic links.
- Sorting.
- Search.
- File metadata.
- File preview.
- Remote file editing.
- Transfer queue.
- Resume interrupted transfer.
- Parallel transfer.
- Checksum verification.
- Transfer progress.
- Transfer cancellation.
- Transfer history.

Use secure transfer operations.

Prevent accidental overwrites through confirmation policies.

For remote file editing:

1. Download temporary copy.
2. Record remote metadata.
3. Open editor.
4. Save changes.
5. Validate remote modification state.
6. Upload safely.
7. Verify the result.

Support conflict detection if the remote file changed while being edited.

11. SERVER MONITORING

Create a server monitoring subsystem.

Collect actual metrics through authorized connections.

Support:

- CPU usage.
- Memory usage.
- Swap.
- Disk usage.
- Network throughput.
- Uptime.
- Load average.
- Running processes.
- Disk I/O.
- Network interfaces.
- System information.
- Operating system information.

Monitoring must distinguish:

- Actual measurement.
- Estimated value.
- Unavailable metric.
- Stale metric.

Do not fabricate metrics.

Create configurable polling intervals.

Avoid excessive SSH requests.

Where possible, use lightweight command execution and structured output.

Support optional Windows monitoring through appropriate Windows management interfaces or authorized collection mechanisms.

12. NETWORK TOOLS

Implement:

- DNS lookup.
- Ping.
- TCP connectivity testing.
- Port testing.
- Traceroute where platform support permits.
- Network interface information.
- IP information.
- Connection diagnostics.
- Proxy testing.
- SSH tunnel testing.
- WebSocket handshake diagnostics.
- TLS certificate inspection.

All tools must operate on explicitly selected targets.

Do not implement unauthorized scanning or stealth activity.

13. AUTOMATION ENGINE

Create an automation subsystem.

Features:

- Command snippets.
- Script templates.
- Command collections.
- Task variables.
- Environment profiles.
- Batch command execution.
- Multi-server execution.
- Scheduled execution.
- Task queue.
- Execution history.
- Output capture.
- Execution timeout.
- Retry policies.
- Failure handling.
- Notifications.
- User approval for sensitive operations.

Support execution modes:

- Single server.
- Multiple selected servers.
- Server groups.
- Sequential execution.
- Controlled parallel execution.

Dangerous operations must require explicit confirmation.

Automation must never silently execute privileged destructive commands.

14. SETTINGS CENTER — COMPLETE SPECIFICATION

Settings is a first-class product subsystem.

It must not be a collection of disconnected UI controls.

Implement a centralized Settings Engine in Rust.

Every setting must have:

- Stable identifier.
- Data type.
- Default value.
- Current value.
- Validation rules.
- Scope.
- Description.
- Persistence policy.
- Migration policy.
- Runtime application behavior.
- Reset behavior.
- Security classification where relevant.

14.1 Settings architecture

Implement three configuration scopes.

Global Settings

Default settings for the entire application.

Protocol Profiles

Settings specific to:

- SSH.
- SFTP.
- VNC.
- RDP.
- WebSocket.
- Mosh.
- Telnet.
- Serial.

Server Overrides

Configuration specific to individual server connections.

Configuration precedence:

Server Override > Protocol Profile > Global Default.

Do not overwrite server-specific configuration when global settings change.

14.2 General & Appearance

Implement:

- Dark theme.
- Light theme.
- System theme.
- Custom themes.
- Accent color.
- Custom palette.
- Language.
- Font family.
- Font size.
- Font weight.
- UI density.
- Compact layout.
- Comfortable layout.
- Spacious layout.
- Navigation layout.
- Bottom navigation.
- Dashboard layout.
- Widget visibility.
- Animation preferences.
- Animation speed.
- Haptic feedback.
- Startup screen.
- Last workspace restoration.
- Orientation preferences.
- Fullscreen behavior.
- Accessibility preferences.

14.3 Connections & Network

Implement:

- Connection timeout.
- Handshake timeout.
- Read timeout.
- Write timeout.
- Keepalive.
- Reconnection.
- Retry count.
- Exponential backoff.
- DNS configuration.
- IPv4 preference.
- IPv6 preference.
- Proxy selection.
- HTTP proxy.
- HTTPS proxy.
- SOCKS4.
- SOCKS5.
- Proxy authentication.
- Proxy bypass rules.
- Network interface preference.
- Metered network policy.
- Wi-Fi-only mode.
- Mobile data policy.
- Bandwidth limit.
- Connection diagnostics.

14.4 SSH Settings

Implement:

- Authentication preference.
- SSH key preference.
- Host key verification.
- Known hosts.
- Cipher preferences.
- Key exchange preferences.
- MAC preferences.
- Compression.
- Keepalive.
- PTY settings.
- Environment variables.
- Shell preference.
- Agent forwarding.
- Local forwarding.
- Remote forwarding.
- Dynamic forwarding.
- Jump host configuration.
- OpenSSH config import.

14.5 Terminal Settings

Implement:

- Font family.
- Font size.
- Line height.
- Cursor type.
- Cursor blinking.
- Color schemes.
- ANSI palette.
- Background opacity.
- Scrollback size.
- Word wrapping.
- UTF-8 behavior.
- Bracketed paste.
- Bell behavior.
- Mouse reporting.
- Clipboard behavior.
- Extra keyboard row.
- Shortcut configuration.
- Function keys.
- Hardware keyboard mapping.
- Command history.
- Snippet configuration.
- Paste confirmation.

14.6 Remote Desktop Settings

Common

- Scaling.
- Zoom.
- Resolution.
- Fullscreen.
- Orientation.
- FPS.
- Color depth.
- Input mode.
- Touch mode.
- Trackpad mode.
- Mouse mode.
- Gesture sensitivity.
- Scroll sensitivity.
- Keyboard mapping.
- External keyboard.
- Clipboard synchronization.
- Performance profile.

VNC

- RFB version negotiation.
- Authentication preference.
- Encoding preference.
- Compression.
- JPEG quality.
- Cursor behavior.
- Clipboard encoding.
- WebSocket URL.
- WebSocket path.
- WS/WSS mode.
- Gateway configuration.
- Framebuffer optimization.

RDP

- NLA.
- TLS.
- Security negotiation.
- RDP Gateway.
- Dynamic resolution.
- Multi-monitor.
- Clipboard redirection.
- Audio redirection.
- Microphone redirection.
- Drive redirection.
- Printer redirection.
- Smart card redirection.
- Bitmap caching.
- Graphics configuration.
- Color depth.
- Performance configuration.

Unsupported options must be visibly disabled with an explanation, not presented as working.

14.7 SFTP & File Manager Settings

Implement:

- Download directory.
- Upload directory.
- Parallel transfer limit.
- Transfer chunk size.
- Speed limit.
- Resume transfers.
- Retry transfers.
- Overwrite confirmation.
- Hidden file visibility.
- Sorting.
- Symbolic link behavior.
- Timestamp preservation.
- Checksum verification.
- File editor preferences.
- Autosave.
- Remote backup before editing.
- Transfer notifications.

14.8 Security & Privacy Settings

Implement:

- Credential vault.
- Master password.
- Biometric unlock.
- Android Keystore.
- Encrypted credential storage.
- Private key encryption.
- Passphrase protection.
- Automatic lock.
- Clipboard clearing.
- Sensitive log redaction.
- Session lock.
- Certificate validation.
- Certificate fingerprints.
- Custom CA.
- SSH host fingerprints.
- Known hosts.
- Security audit.
- Login history.
- Authentication failure history.
- Security event notifications.
- Local database protection.

Security defaults must be safe.

Never expose an option that silently bypasses critical security validation.

14.9 Performance Settings

Implement:

- CPU optimization preferences.
- Memory budget.
- Rendering mode.
- GPU acceleration.
- Frame rate.
- Image cache.
- Framebuffer cache.
- Compression.
- Network buffers.
- Parallel operations.
- Adaptive quality.
- Low bandwidth mode.
- Battery saver.
- High performance mode.
- Background resource limits.
- Idle session handling.

Ensure that memory settings are enforced where technically possible.

14.10 Sessions & Workspace Settings

Implement:

- Maximum concurrent sessions.
- Default workspace.
- Tab layout.
- Split view.
- Session naming.
- Session grouping.
- Session persistence.
- Restore workspace.
- Automatic reconnect.
- Idle timeout.
- Background policy.
- Session notifications.
- Session history retention.
- Session recording configuration.

14.11 Automation Settings

Implement:

- Snippet defaults.
- Task scheduling.
- Execution timeout.
- Retry policy.
- Parallel execution limits.
- Command approval.
- Task history.
- Output retention.
- Notification preferences.
- Script variables.
- Environment profiles.

14.12 Notifications Settings

Implement:

- Connection notifications.
- Disconnection notifications.
- Reconnection failure.
- Authentication failure.
- Transfer completion.
- Transfer failure.
- CPU alerts.
- RAM alerts.
- Disk alerts.
- Network alerts.
- Automation notifications.
- Certificate expiration warnings.

Support notification categories and per-server preferences.

14.13 Storage & Backup Settings

Implement:

- Database storage.
- Cache location where platform permits.
- Automatic backups.
- Manual backup.
- Restore backup.
- Encrypted backup.
- Configuration export.
- Configuration import.
- SSH configuration import.
- Data retention.
- Log retention.
- Cache cleanup.
- Database integrity checks.
- Migration status.
- Storage usage.

Never export sensitive credentials without explicit encrypted export and user confirmation.

14.14 Logs & Diagnostics Settings

Implement:

- Error logging.
- Warning logging.
- Info logging.
- Debug logging.
- Trace logging.
- SSH logs.
- VNC logs.
- RDP logs.
- WebSocket logs.
- Network logs.
- SFTP logs.
- Authentication logs.
- Crash reports.
- Diagnostic export.
- Log filtering.
- Log retention.

Default logging must be conservative.

Redact secrets before writing any log.

14.15 Extensions & Developer Settings

Implement:

- Plugin registry.
- Plugin permissions.
- Plugin enable/disable.
- Extension metadata.
- Protocol compatibility.
- Developer diagnostics.
- Feature flags.
- Experimental features.
- Build information.
- Dependency licenses.
- Crash diagnostics.
- Internal API documentation.

Plugins must run with restricted permissions and must not automatically inherit access to the credential vault.

14.16 Settings UX

Implement:

- Settings search.
- Search suggestions.
- Category navigation.
- Recently changed settings.
- Favorite settings.
- Reset individual setting.
- Reset category.
- Reset all settings.
- Import/export settings.
- Configuration profiles.
- Unsaved changes.
- Apply.
- Cancel.
- Restore defaults.
- Advanced settings.
- Configuration validation.
- Conflict detection.
- Per-setting descriptions.
- Recommended configuration.
- Unsupported feature explanations.

Settings must be searchable across all categories.

Example:

Searching for "WebSocket" should find related configuration from Network, VNC, Security, and Diagnostics.

14.17 Settings behavior

Changing a setting must have a defined effect.

Examples:

- Changing terminal font size must immediately affect the terminal renderer.
- Changing VNC image quality must affect VNC encoding preferences where supported.
- Changing reconnect attempts must affect the actual connection manager.
- Changing proxy settings must affect newly created connections and explicitly reconfigured sessions.
- Changing security policy must affect actual authentication and certificate validation.
- Changing logging level must affect the diagnostics subsystem.

Never implement decorative settings.

15. SETTINGS DATABASE DESIGN

Create a versioned SQLite schema.

Recommended tables:

app_settings
setting_definitions
protocol_profiles
server_settings
ui_preferences
connection_profiles
credential_metadata
certificate_store
known_hosts
notification_rules
automation_settings
automation_jobs
backup_jobs
plugin_registry
audit_events
session_history
diagnostic_settings

Use typed values or a validated structured configuration representation.

Sensitive secrets must be stored separately from ordinary preferences.

Use migrations.

Every migration must be tested against previous schema versions.

Implement:

- Migration rollback strategy where possible.
- Schema versioning.
- Integrity checks.
- Transactional configuration updates.
- Configuration backup.
- Configuration restore.
- Default configuration initialization.

16. UI/UX DESIGN SYSTEM

The visual quality must be professional and consistent.

Avoid generic AI-generated dashboard patterns.

Do not make the UI look like a basic web administration template.

16.1 Design direction

Create a premium technical application.

Visual principles:

- Dark-first design.
- High contrast.
- Clear typography.
- Restrained accent colors.
- Carefully organized information density.
- Clean iconography.
- Consistent spacing.
- Minimal decorative effects.
- Meaningful animations.
- Precise visual hierarchy.

Use light theme as a fully supported alternative.

16.2 Main navigation

Recommended main sections:

1. Home.
2. Servers.
3. Terminal.
4. Remote Desktop.
5. Files.
6. Monitor.
7. Tools.
8. Settings.

The navigation should adapt to available screen size.

Do not overload the bottom navigation with every individual feature.

Use categorized tool drawers or expandable navigation for secondary features.

16.3 Dashboard

Dashboard should include:

- Server overview.
- Online/offline status.
- Recent connections.
- Favorite servers.
- CPU overview.
- RAM overview.
- Disk overview.
- Active sessions.
- Recent activities.
- Transfer status.
- Quick actions.
- Alerts.
- Connection shortcuts.

Widgets must be configurable.

All metrics must originate from actual collected data.

16.4 Server detail page

Each server should have:

- Server identity.
- Hostname.
- IP address.
- Protocol availability.
- Connection status.
- Operating system.
- Last connected time.
- CPU.
- RAM.
- Disk.
- Network.
- Active sessions.
- SSH shortcut.
- RDP shortcut.
- VNC shortcut.
- SFTP shortcut.
- Edit profile.
- Connection diagnostics.

16.5 Remote desktop interface

The remote desktop viewer must prioritize usable desktop space.

Provide:

- Floating toolbar.
- Keyboard toggle.
- Mouse toggle.
- Touch mode toggle.
- Zoom controls.
- Fullscreen.
- Clipboard.
- Session information.
- Disconnect.
- Display settings.

Toolbar must not permanently obstruct the remote desktop.

16.6 Terminal interface

Support:

- Multiple terminal tabs.
- Split terminal.
- Search.
- Copy.
- Paste.
- Select.
- Keyboard toolbar.
- Terminal settings.
- Session information.
- Connection status.

17. SECURITY ARCHITECTURE

Create a dedicated security architecture document.

Security domains:

1. Credential protection.
2. Authentication.
3. Host identity.
4. TLS.
5. SSH host verification.
6. RDP security.
7. Session isolation.
8. Local storage.
9. Clipboard security.
10. Logging security.
11. Plugin isolation.
12. Automation permissions.
13. Android permissions.

Use Android Keystore for appropriate key protection.

Use established cryptographic implementations.

Do not create custom cryptographic algorithms.

Create threat models covering:

- Stolen Android device.
- Malicious proxy.
- MITM attack.
- Compromised server.
- Credential leakage.
- Malicious plugin.
- Malicious imported configuration.
- Session hijacking.
- Log leakage.
- Unsafe automation scripts.

Every identified threat must have a mitigation or documented residual risk.

18. PERFORMANCE & RESOURCE MANAGEMENT

The application must remain responsive while managing multiple connections.

Implement:

- Asynchronous networking.
- Bounded queues.
- Backpressure.
- Resource limits.
- Session cleanup.
- Cancellation tokens.
- Connection timeouts.
- Memory monitoring.
- Background task management.
- Efficient framebuffer updates.
- Dirty-region rendering.
- Image decoding optimization.
- Cache management.
- Adaptive rendering.
- Battery-aware behavior.

Avoid unbounded queues.

Avoid spawning unlimited background tasks.

Avoid holding unnecessary framebuffer copies.

Test on real Android hardware, not only desktop emulators.

Define performance targets after establishing a baseline on representative devices.

19. ANDROID LIFECYCLE

Handle:

- Activity recreation.
- Screen rotation.
- Application backgrounding.
- Process termination.
- Network changes.
- Battery optimization.
- Foreground service restrictions.
- Notification permissions.
- App restoration.
- Session recovery.
- Storage permissions.

Do not promise uninterrupted connections when Android system restrictions make that impossible.

Make session behavior transparent to the user.

20. TESTING STRATEGY

Testing is mandatory.

20.1 Rust unit tests

Test:

- Configuration validation.
- Protocol parsing.
- Authentication handling.
- Session lifecycle.
- Error mapping.
- Reconnection.
- Timeout handling.
- Database operations.
- Security policy.
- Serialization.

20.2 Protocol tests

SSH:

- Authentication.
- Host key validation.
- PTY.
- Interactive shell.
- Forwarding.
- Disconnection.

VNC:

- RFB negotiation.
- Authentication.
- Framebuffer parsing.
- Encodings.
- Keyboard.
- Mouse.
- TCP.
- WebSocket.
- Secure WebSocket.

RDP:

- Negotiation.
- TLS.
- NLA.
- Framebuffer updates.
- Keyboard.
- Mouse.
- Clipboard.
- Dynamic resolution.
- Gateway behavior.

SFTP:

- Upload.
- Download.
- Resume.
- Rename.
- Permissions.
- Error recovery.

20.3 Security tests

Test:

- Invalid certificates.
- Invalid host fingerprints.
- Wrong passwords.
- Expired credentials.
- Unauthorized access.
- Log redaction.
- Malformed protocol data.
- Oversized messages.
- Malicious configuration imports.
- Credential storage.
- Plugin permissions.

20.4 Performance tests

Measure:

- Startup time.
- Memory usage.
- CPU usage.
- Frame rendering.
- Framebuffer updates.
- Transfer throughput.
- Reconnection time.
- Multiple concurrent sessions.
- Battery consumption.

20.5 Real-device verification

Test:

- Android installation.
- Android lifecycle.
- Touch gestures.
- Hardware keyboard.
- Clipboard.
- File selection.
- Notifications.
- Secure storage.
- Wi-Fi connection.
- Mobile data connection.
- Screen rotation.
- Background operation.

21. ACCEPTANCE CRITERIA

A feature can only be marked complete when:

1. Implementation exists.
2. The UI is connected to actual functionality.
3. Input validation works.
4. Error handling works.
5. Security requirements are satisfied.
6. Unit tests pass.
7. Relevant integration tests pass.
8. Runtime verification succeeds.
9. Documentation exists.
10. No unresolved critical defect remains.

Maintain a feature status registry:

- NOT STARTED.
- IN PROGRESS.
- IMPLEMENTED.
- TESTED.
- VERIFIED.
- BLOCKED.
- DEFERRED.

Do not confuse IMPLEMENTED with VERIFIED.

22. DEVELOPMENT WORKFLOW

Follow this development sequence.

DISCOVERY
    ↓
REQUIREMENTS ANALYSIS
    ↓
ARCHITECTURE DESIGN
    ↓
DEPENDENCY AUDIT
    ↓
TECHNICAL SPECIFICATION
    ↓
DATABASE DESIGN
    ↓
SECURITY DESIGN
    ↓
UI/UX DESIGN
    ↓
IMPLEMENTATION PLAN
    ↓
FOUNDATION BUILD
    ↓
PROTOCOL IMPLEMENTATION
    ↓
UI INTEGRATION
    ↓
UNIT TESTING
    ↓
INTEGRATION TESTING
    ↓
RUNTIME VERIFICATION
    ↓
SECURITY AUDIT
    ↓
PERFORMANCE AUDIT
    ↓
VISUAL VERIFICATION
    ↓
RELEASE VERIFICATION

Do not skip phases.

Do not start building all modules simultaneously before their interfaces and dependencies have been established.

23. DEVELOPMENT ROADMAP

Phase 0 — Discovery and Architecture

Deliverables:

- Product requirements.
- Technical feasibility report.
- Dependency audit.
- Protocol support matrix.
- Rust workspace architecture.
- UI framework decision.
- Security threat model.
- Database design.
- Testing strategy.

Phase 1 — Foundation

Implement:

- Android application foundation.
- Rust core.
- Rust/Android bridge.
- Settings engine.
- SQLite.
- Credential vault.
- Connection manager.
- Session manager.
- Event system.
- Error system.
- Logging.

Phase 2 — SSH

Implement:

- SSH connection.
- Authentication.
- Host verification.
- Terminal.
- Keyboard.
- Terminal rendering.
- Session management.
- SSH configuration.

Phase 3 — SFTP

Implement:

- Remote file browser.
- Upload.
- Download.
- Transfer queue.
- File operations.
- Remote editor.

Phase 4 — VNC

Implement:

- RFB engine.
- TCP transport.
- WebSocket transport.
- Secure WebSocket.
- Framebuffer.
- Input.
- Clipboard.
- Desktop rendering.

Phase 5 — RDP

Implement:

- RDP protocol engine.
- Security negotiation.
- TLS.
- NLA where supported.
- Graphics.
- Input.
- Clipboard.
- Display configuration.
- Gateway support where feasible.

Phase 6 — Network & Advanced Tools

Implement:

- SSH tunnels.
- SOCKS5.
- Jump hosts.
- Mosh.
- Telnet.
- Serial.
- Network diagnostics.

Phase 7 — Monitoring & Automation

Implement:

- Server metrics.
- Process management.
- Monitoring alerts.
- Snippets.
- Scheduled tasks.
- Batch execution.

Phase 8 — Advanced Settings

Implement:

- Complete Settings Center.
- Configuration profiles.
- Import/export.
- Advanced diagnostics.
- Backup.
- Plugin architecture.

Phase 9 — Optimization

Implement:

- Rendering optimization.
- Memory optimization.
- Network optimization.
- Battery optimization.
- Multi-session optimization.
- Android lifecycle hardening.

Phase 10 — Release

Deliver:

- Release APK.
- Release build configuration.
- Dependency license report.
- Security report.
- Test report.
- Known limitations.
- Installation instructions.
- User documentation.
- Developer documentation.

24. DOCUMENTATION REQUIREMENTS

Create and maintain:

docs/
├── product/
│   ├── product-requirements.md
│   └── feature-matrix.md
│
├── architecture/
│   ├── system-architecture.md
│   ├── rust-workspace.md
│   ├── android-integration.md
│   ├── protocol-architecture.md
│   └── event-system.md
│
├── protocols/
│   ├── ssh.md
│   ├── sftp.md
│   ├── vnc-rfb.md
│   ├── websocket.md
│   ├── rdp.md
│   └── network-transport.md
│
├── security/
│   ├── threat-model.md
│   ├── credential-vault.md
│   ├── certificate-validation.md
│   └── security-policies.md
│
├── database/
│   ├── schema.md
│   └── migrations.md
│
├── settings/
│   ├── settings-architecture.md
│   ├── settings-catalog.md
│   └── configuration-precedence.md
│
├── ui-ux/
│   ├── design-system.md
│   ├── navigation.md
│   └── screen-specifications.md
│
├── testing/
│   ├── test-strategy.md
│   ├── compatibility-matrix.md
│   └── verification-reports.md
│
├── roadmap/
│   └── implementation-roadmap.md
│
└── release/
    └── release-checklist.md

Documentation must reflect actual implementation.

Never document an unsupported feature as available.

25. CODING AGENT EXECUTION RULES

These rules are mandatory.

1. Inspect the existing repository before changing anything.
2. Do not overwrite existing working code without understanding its purpose.
3. Preserve existing architecture decisions unless a documented technical reason justifies changing them.
4. Create an implementation plan before major changes.
5. Work in small, independently verifiable milestones.
6. Use typed Rust APIs.
7. Avoid unnecessary dependencies.
8. Avoid giant monolithic source files.
9. Avoid duplicated connection logic.
10. Centralize configuration validation.
11. Centralize error handling.
12. Keep protocol implementations isolated.
13. Write tests alongside implementation.
14. Run formatting and lint checks.
15. Run relevant tests after every significant change.
16. Check Android builds regularly.
17. Never hide compiler errors.
18. Never bypass failing tests merely to claim completion.
19. Never remove security checks to make a connection work.
20. Never fabricate test results.
21. Never claim a build succeeded without executing it.
22. Record all known limitations.
23. Update documentation after changing interfaces.
24. Keep a progress registry.
25. Preserve reproducible build instructions.

Use:

- "cargo fmt --check"
- "cargo clippy"
- "cargo test"
- Android cross-compilation.
- Android APK build.
- Integration tests.
- Security tests.

Select appropriate Android Rust targets based on the minimum Android version and device compatibility.

26. FINAL DELIVERABLES

The final project must contain:

1. Complete Rust workspace.
2. Android application.
3. Working SSH engine.
4. Working terminal.
5. Working SFTP engine.
6. Working VNC engine.
7. Working TCP transport.
8. Working WebSocket transport.
9. Working WSS transport.
10. Working RDP implementation to its verified support level.
11. Connection manager.
12. Session manager.
13. Credential vault.
14. Complete Settings Center.
15. Server dashboard.
16. Remote desktop interface.
17. File manager.
18. Server monitoring.
19. Network tools.
20. Automation engine.
21. Security subsystem.
22. Database and migrations.
23. Test suites.
24. Technical documentation.
25. Build scripts.
26. Installable APK.

If any feature is not fully implemented, provide an explicit status and explanation.

Do not manufacture a completed deliverable by filling screens with placeholder content.

27. FIRST TASK — START HERE

Before writing large amounts of code, perform the following actions.

TASK 1 — Repository inspection

Inspect:

- Current directory.
- Existing project files.
- Existing Rust toolchain.
- Android SDK and NDK.
- Available Android build tools.
- Rust target support.
- Existing dependencies.
- Existing project architecture.

TASK 2 — Feasibility analysis

Investigate:

- Rust Android UI frameworks.
- Android integration strategy.
- SSH library suitability.
- RFB implementation strategy.
- WebSocket transport implementation.
- RDP library compatibility.
- SFTP implementation.
- Database strategy.
- Credential protection.
- Rendering options.

TASK 3 — Technical decisions

Create a documented decision for:

- UI framework.
- Rust/Android integration.
- Minimum Android version.
- Rust edition.
- Async runtime.
- Database.
- Credential storage.
- SSH engine.
- VNC engine.
- RDP engine.
- Rendering engine.
- Testing environment.

TASK 4 — Master specification

Write all technical specifications before implementing complex protocol engines.

TASK 5 — Foundation implementation

Build the workspace, application shell, configuration system, security foundation, and initial tests.

TASK 6 — Report

Return a report containing:

- What was inspected.
- What was decided.
- What was implemented.
- What was tested.
- What passed.
- What failed.
- What remains.
- The exact next implementation milestone.

Do not attempt to finish the entire product in one uncontrolled coding operation.

---

FINAL PRODUCT STANDARD

Remote Studio must feel like a professional remote administration platform, not a collection of unrelated utilities.

Its core strengths must be:

- One unified server manager.
- One centralized credential vault.
- One connection architecture.
- Independent protocol engines.
- Real SSH, SFTP, VNC, and RDP functionality.
- Native WS/WSS support for VNC.
- Advanced terminal.
- Advanced remote desktop.
- Complete Settings Center.
- Reliable session management.
- Strong security.
- Efficient Android resource usage.
- Expandable modular architecture.

The application must be designed to grow without requiring a complete architectural rewrite every time a new protocol or feature is introduced.

PRIMARY OBJECTIVE: BUILD A REAL, SECURE, HIGH-PERFORMANCE, FULL-FEATURED ANDROID REMOTE MANAGEMENT APPLICATION WITH A RUST-FIRST CORE.

Quality, correctness, security, and verifiable functionality take priority over superficial feature counts and development speed.