# Privacy and network access

BREWER-E stores local settings and profile material in the Windows user profile using DPAPI. Avoid sharing state files, subscription links, screenshots of real connections, credentials or raw logs. Portable backups contain private configuration. Protect the file and password separately.

Direct routes bypass VPN servers. Engine downloads contact GitHub. Subscriptions, rule lists and speed tests contact external hosts. Optional location lookup sends the public IP or a server IP to ipwho.is. The globe can use manually entered coordinates without that lookup.

The Windows service is privileged. Only install it from a trusted path. Running two TUN clients can change which route Windows uses. A running process is not proof of end-to-end connectivity.
