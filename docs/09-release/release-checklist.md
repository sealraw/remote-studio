# Release Checklist — Remote Studio

To be executed at Phase 10; each item requires recorded evidence.

- [ ] All FEATURE-MATRIX rows reach TESTED or carry explicit NOT IMPLEMENTED/DEFERRED status
- [ ] cargo fmt/clippy/test green on final tree
- [ ] cargo-ndk release builds for arm64-v8a + x86_64 succeed
- [ ] assembleRelease produces signed APK (minSdk 26)
- [ ] Security review vs threat-model complete; security-test-plan rows executed
- [ ] Performance baseline recorded vs Phase 9 targets
- [ ] License report generated (cargo licenses via cargo-about or equivalent)
- [ ] Known limitations written (device-unverified items explicit)
- [ ] Build guide validated from clean checkout
- [ ] User docs + developer docs synced with actual behavior
