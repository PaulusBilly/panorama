"""One libtorrent seeder on 127.0.0.1 with its own upload cap.

Args: torrent_file data_dir port upload_bytes_per_sec tracker_url
Prints {"event": "ready"} then {"event": "stats", "uploaded": payload bytes} every 250 ms.
"""

import json
import sys
import time

import libtorrent as lt

torrent, data_dir, port, limit, tracker = sys.argv[1:6]
session = lt.session({
    "listen_interfaces": "127.0.0.1:%s" % port,
    "enable_dht": False, "enable_lsd": False, "enable_upnp": False, "enable_natpmp": False,
    # TCP only: Panorama's engine has no listener, so it never makes uTP connections.
    "enable_incoming_utp": False, "enable_outgoing_utp": False,
    "upload_rate_limit": int(limit),
    "allow_multiple_connections_per_ip": True,
    "alert_mask": 0,
})
# libtorrent exempts local peers from rate limits by default (they only get the local peer
# class). Put every address in the global class so the cap applies on loopback too.
classes = lt.ip_filter()
classes.add_rule("0.0.0.0", "255.255.255.255", 1 << lt.session.global_peer_class_id)
session.set_peer_class_filter(classes)

params = lt.add_torrent_params()
params.ti = lt.torrent_info(torrent)
params.save_path = data_dir
params.trackers = [tracker]
# The data is known to be complete: skip a 1 GiB hash check on every start.
params.flags = (params.flags | lt.torrent_flags.seed_mode) & ~lt.torrent_flags.auto_managed & ~lt.torrent_flags.paused
handle = session.add_torrent(params)
print(json.dumps({"event": "ready"}), flush=True)
while True:
    status = handle.status()
    print(json.dumps({"event": "stats", "uploaded": status.total_payload_upload,
                      "peers": status.num_peers}), flush=True)
    time.sleep(0.25)
