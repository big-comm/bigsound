# Support

## Start with diagnostics

In BigSound's window, open the menu and choose **Relatório de diagnóstico…**,
or run:

```bash
bigsound doctor
biglinux-microphone-cli doctor
```

When reporting a problem, include:

- BigLinux/Manjaro version and kernel;
- PipeWire and WirePlumber versions;
- CPU model and whether the problem appears only under load or on battery;
- microphone model/connection type (USB, analog, Bluetooth, webcam, etc.);
- selected noise-reduction model and the one the report shows running;
- exact error message;
- whether the problem reproduces after restarting PipeWire/WirePlumber.

Do not attach private recordings unless they are necessary and intentionally prepared for sharing. Review logs for usernames, paths and device identifiers before posting them publicly.

## Audio problems

If the microphone cuts out, sounds robotic or causes XRUNs:

1. switch noise reduction to **Leve**;
2. disable optional processing temporarily;
3. check the diagnostic report;
4. reproduce with one application recording the microphone;
5. include the result in the issue.

For echo problems, test with headphones first. That separates acoustic speaker-to-microphone leakage from processing/routing issues.
