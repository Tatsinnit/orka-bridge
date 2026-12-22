# Local K3s guest inputs

The optional `engine` field selects how the image builder stages a guest. Omitting it keeps the original kind identity. The `k3s-host` engine accepts only `bridge-guest-inputs/v2` source locks. Production validation always rejects it, even if a source preview allowlist contains its input identity.

## What the builder checks

1. Start with the reviewed Orka source profile in `versions.json`, including its chart, image descriptor, five application images, model gateway and launcher pins. Retain the original kind CLI and kind node OCI input on the builder. The CLI SHA-256 must match the existing Bridge preview metadata for that architecture. The builder verifies the node archive and keeps its three JSON documents for the kmx offline manifest. The K3s bundle omits the kind executable, OCI layers and Docker archive.
2. Add `k3s` and `k3s-airgap` to the lock's `tools` using the version and Linux platform digests in `k3s-versions.json`. The pins come from the stock [K3s v1.35.11+k3s1 assets](https://github.com/k3s-io/k3s/releases/tag/v1.35.11%2Bk3s1). The bundle includes `tools/k3s` and `k3s/k3s-airgap-images-{architecture}.tar.zst`. Input paths may change during collection and staging. Engine, selected versions and file digests remain part of the input identity.
3. Build a clean K3s-capable kmx for Linux and generate its matching `kmx-offline/v1` install manifest. Verify embedded revision, version and executable SHA-256 independently. In a disposable local builder copy only, populate `localKmx[architecture]` in `k3s-versions.json` with those three string fields named `revision`, `version` and `sha256`. Use the full 40-character Git revision and 64-character lowercase hexadecimal digest. Update the lock's `kmx` and `kmx-offline-manifest` entries with the same version and each file's own hash. Keep the original profile, chart, artifact and model pins. Ship the same local policy beside the guest lock validator.

The checked-in local map is empty. The previous kind-only kmx revision and its platform binaries are explicitly rejected. The input lock cannot approve its own kmx build. Packaging checks byte identity against the separate builder policy. kmx checks its embedded build identity during offline installation. A reviewed kmx build, guest boot and offline install tests, and separate release approval remain outstanding.

## Offline verification

From the repository root run `PYTHONPATH=images python3.13 -m unittest guest.tests.test_k3s_offline`. The tests use synthetic bytes for both architectures. They do not download, launch, or qualify a VM.

## Persistent single-node profile

The local profile stages stock K3s and its offline images. The builder still verifies the selected input package hashes but omits the separate Debian docker.io, containerd and runc packages on this engine. K3s supplies its own runtime. Legacy mount targets remain for the unchanged early boot contract. Reject a base carrying prior Kubernetes, Rancher or CNI state. Check the state identity, current boot, one node and its CA binding before handing control to kmx. The K3s daemon uses 0022 to allow non-root image entrypoints to traverse their root filesystem. The credential mount, descriptor, selected kubeconfig and infrastructure unit retain their private modes.

The stock CoreDNS deployment can appear after the node first reports Ready. Wait for creation before kmx checks its rollout. After a successful import, allow up to one second of delays for the local CRI index to catch up before repeating a large import. A mismatch never grants readiness. Use the normal kmx installer and require its real Helm release, volumes, exact images, workloads and Orka readiness on reuse.

## Registry, listener and restart policy

The builder stages these files beside the K3s unit and records their hashes in the build receipt.

- `/etc/rancher/k3s/registries.yaml` sends every registry to a closed loopback endpoint. `--disable-default-registry-endpoint` alone covers only registries that this file configures, and K3s discards an entry with no endpoint. A missing image therefore fails locally, without a DNS lookup or a connection to its registry.
- `/usr/lib/bridge/k3s-listeners` runs before each K3s start and drops new connections on every link except loopback and the pod network, for IPv4 and IPv6. This covers the API server, the kubelet and NodePorts. K3s does not start if the rules cannot be loaded. The rules use the `iptables` in the Debian base.
- K3s restarts after a failure, at most three starts in ten minutes. While it restarts, the endpoint reports infrastructure as starting; once it stops for good, as failed. The one-shot infrastructure unit stays active either way, so its state alone proves nothing after it completes.

`k3s_boot_test.py` checks this on a disposable copy of the CI base reference guest, using the staged files, the pinned K3s release and `k3s_host.py`:

1. CoreDNS becomes ready, so the filter lets pods reach the API server. Pulls of five missing images are refused by the policy, and the packet capture holds no registry lookup or outside connection.
2. Host connections to ports 6443 and 10250 on the guest's NIC fail. With the filter removed the same connections succeed.
3. K3s is killed. It restarts, readiness returns and the filter is back. Further kills use up the restart limit, and readiness reports failed.

The Guest boot workflow runs it on every guest change. It installs no Orka or kmx, so it does not qualify a complete K3s guest. The host probe covers IPv4; for IPv6 the check verifies only that the rules are loaded. K3s picks its address from the default route, and the check keeps the default route that a NAT network supplies.

## Reproduce the paired inputs

Use CPython 3.14.2 with Zstandard 1.5.7. The proof includes the compression
library version. Run the following from the checkout root with the stock
airgap archives in `$ASSETS` and a new output directory for each architecture.

```sh
for arch in arm64 amd64
do
  for action in build verify
  do
    # Four images, then the three-image prebound selection.
    for selection in "" --prebound
    do
      python3.14 images/guest/select_airgap.py "$action" $selection \
        --arch "$arch" --assets "$ASSETS" --pins images/guest/k3s-versions.json \
        --out "$OUTPUT/$arch"
    done
  done
done
```

This was last run on 2026-12-22 on Linux amd64, with CPython 3.14.8 and Zstandard
1.5.7, against the four-image (without `--prebound`) and three-image selections for
both architectures. All four archives and proofs matched the pins in
`k3s-versions.json`. A build with another Zstandard version records that version in
the proof, so it cannot match. The Guest inputs workflow runs the selector on small
synthetic archives, not on the published ones.

Use the reviewed catalog digest from an independent source. The paired
kmx test fixture can exercise the proposal format. It grants no install
permission. Each identity file records the clean revision, version and
SHA-256 of its corresponding Linux executable.

```sh
python3.14 images/guest/prebound_policy.py \
  --catalog "$CATALOG" --catalog-sha256 "$REVIEWED_SHA256" \
  --build arm64 "$INPUTS/kmx-arm64.json" "$INPUTS/kmx-arm64" \
  --build amd64 "$INPUTS/kmx-amd64.json" "$INPUTS/kmx-amd64" \
  --out "$OUTPUT/proposal.json"
```

The proposal does not modify the trusted policy. Review the release catalog,
both binaries, Helm artifacts and platform image identities together before
changing that policy. Rebuild the matching guest and requalify existing
workspaces whenever one of these inputs changes.
