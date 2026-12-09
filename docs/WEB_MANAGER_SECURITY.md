# Web Manager password recovery

The camera master password protects camera inventory and saved camera credential changes. It is not the global WallVision Manager login: read-only status, panel switching, display and network operations remain available without a camera-configuration session.

## Change the password normally

Open **Администрирование → Журнал WallVision → Смена мастер-пароля**. Enter the current password and a new password of at least 12 printable ASCII characters. A successful change revokes all other active camera-configuration sessions and keeps the current browser session active. Camera configuration and saved credentials are preserved.

## Encrypted backups

Exporting or restoring a configuration backup also requires an active camera-configuration session because the archive contains camera addresses and encrypted credential profiles. The separate backup passphrase encrypts the archive; it does not replace the Web Manager camera session. Safe read-only Manager operations and panel/display/network controls remain available without this session.

## Recover access when the current password is lost

For the standard Debian package installation, the password verifier is stored separately from the WallVision configuration in `/etc/wallvision/auth.json`. Removing only this verifier does not remove camera definitions, panels, encrypted credential profiles, or other WallVision settings.

Run locally on the Raspberry Pi or through an already trusted SSH session:

```sh
sudo systemctl stop wallvision
sudo rm -f /etc/wallvision/auth.json
sudo systemctl start wallvision
```

Then open Web Manager. It will offer first-time master-password setup. Choose a new password with at least 12 printable ASCII characters.

If the service uses a custom `WALLVISION_AUTH_FILE` environment setting, inspect the service configuration and remove only the file configured by that variable. Do not remove `/etc/wallvision/config.yaml`, credential stores, backups, or the whole `/etc/wallvision` directory.

## Full configuration reset is different

The Web Manager **Полный сброс WallVision** action is available only in **Администрирование → Журнал WallVision** during an active camera-configuration session. It requires the exact confirmation phrase `WV` and removes cameras, panels, saved camera credentials, integrations, and WallVision settings while preserving Raspberry Pi OS networking. It is not a password-recovery method. If the password is forgotten, use the SSH recovery procedure above.
