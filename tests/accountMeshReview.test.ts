// Created by NMKato Solutions
import { test } from "node:test";
import assert from "node:assert/strict";
import { isBoundDeviceApprovalReview, isConfirmedPairingReview,
  type DeviceApprovalReview, type PairingReviewConfirmation } from "../src/lib/accountMeshReview.ts";
import type { AccountNetwork } from "../src/lib/accountMeshContract.ts";
import type { PairingState } from "../src/lib/accountMeshPairing.ts";
import { accountMeshCopy } from "../src/lib/accountMeshCopy.ts";

const now = 1_800_000_000_000;
const owner = "10000000-0000-4000-8000-000000000001";
const local = "20000000-0000-4000-8000-000000000001";
const peer = "20000000-0000-4000-8000-000000000002";
const request = "30000000-0000-4000-8000-000000000001";
const fingerprint = (byte: string) => Array(16).fill(byte).join("-");
function fixture() {
  const network: AccountNetwork = {
    ownerId: owner, localDeviceId: local, localFingerprint: fingerprint("11"), localPublicKey: "a".repeat(43),
    mainDeviceId: peer, mainDeviceAvailable: true, accountRevision: 7, accountVerified: true,
    devices: [
      { deviceId: local, ownerUserId: owner, displayName: "Local", personaName: null, platformOs: "macos",
        membershipState: "discovered", fingerprint: fingerprint("11"), publicKey: "a".repeat(43), lastSeenAt: null },
      { deviceId: peer, ownerUserId: owner, displayName: "Peer", personaName: null, platformOs: "macos",
        membershipState: "trusted", fingerprint: fingerprint("22"), publicKey: "b".repeat(43), lastSeenAt: null },
    ],
  };
  const pairing: PairingState = {
    phase: "review", session: { role: "sender", requestId: request, localDeviceId: local,
      peerDeviceId: peer, peerFingerprint: fingerprint("22"), expiresAtMs: now + 180_000 },
    proof: { fingerprint: fingerprint("22"), comparisonCode: "ABCD-1234-5678",
      paired: false, peerCount: 0, transportReady: false }, issue: null,
  };
  const review: DeviceApprovalReview = {
    version: 1, reviewId: "native-review-one", peerDeviceId: peer, peerFingerprint: fingerprint("22"),
    expectedRevision: 7, expiresAt: now + 120_000, proofReady: true, comparisonCode: "ABCD-1234-5678",
  };
  const confirmation: PairingReviewConfirmation = {
    reviewId: review.reviewId, requestId: request, comparisonCode: review.comparisonCode,
  };
  return { network, pairing, review, confirmation };
}

test("a current native code is bound but approval additionally requires explicit matching confirmation", () => {
  const { network, pairing, review, confirmation } = fixture();
  assert.equal(isBoundDeviceApprovalReview(review, pairing, network, now), true);
  assert.equal(isConfirmedPairingReview(null, review, pairing, network, now), false);
  assert.equal(isConfirmedPairingReview(confirmation, review, pairing, network, now), true);
});

test("missing, malformed and different native comparison codes fail closed", () => {
  for (const comparisonCode of [undefined, null, "", "abcd-1234-5678", "ABCD-1234-5678\n", "ABCD-1234-5679"]) {
    const { network, pairing, review, confirmation } = fixture();
    const changed = { ...review, comparisonCode };
    assert.equal(isBoundDeviceApprovalReview(changed, pairing, network, now), false);
    assert.equal(isConfirmedPairingReview(confirmation, changed, pairing, network, now), false);
  }
});

test("matching but malformed comparison values do not become trusted by equality alone", () => {
  for (const code of ["", "ABCD-1234-5678\n", "abcd-1234-5678"]) {
    const { network, pairing, review, confirmation } = fixture();
    review.comparisonCode = code; pairing.proof!.comparisonCode = code; confirmation.comparisonCode = code;
    assert.equal(isConfirmedPairingReview(confirmation, review, pairing, network, now), false);
  }
});

test("an absent or expired exchange cannot retain a visible actionable review", () => {
  const cases: ((pairing: PairingState) => void)[] = [
    p => { p.phase = "waiting"; }, p => { p.session = null; }, p => { p.proof = null; },
    p => { p.session!.expiresAtMs = now; }, p => { p.session!.localDeviceId = peer; },
  ];
  for (const change of cases) {
    const { network, pairing, review, confirmation } = fixture(); change(pairing);
    assert.equal(isConfirmedPairingReview(confirmation, review, pairing, network, now), false);
  }
});

test("replaced request, review or comparison requires a new user confirmation", () => {
  for (const field of ["request", "review", "code"]) {
    const { network, pairing, review, confirmation } = fixture();
    if (field === "request") pairing.session!.requestId = "30000000-0000-4000-8000-000000000002";
    if (field === "review") review.reviewId = "native-review-two";
    if (field === "code") { review.comparisonCode = "EEEE-1234-5678"; pairing.proof!.comparisonCode = review.comparisonCode; }
    assert.equal(isBoundDeviceApprovalReview(review, pairing, network, now), true);
    assert.equal(isConfirmedPairingReview(confirmation, review, pairing, network, now), false);
  }
});

test("an expired review or a review that outlives its exchange cannot be confirmed", () => {
  for (const expiresAt of [now, now - 1, now + 180_001, now + 300_001, Infinity]) {
    const { network, pairing, review, confirmation } = fixture(); review.expiresAt = expiresAt;
    assert.equal(isConfirmedPairingReview(confirmation, review, pairing, network, now), false);
  }
});

test("account, primary revision, revoked peer and local identity changes invalidate the review", () => {
  const cases: ((network: AccountNetwork) => void)[] = [
    n => { n.ownerId = "10000000-0000-4000-8000-000000000002"; },
    n => { n.accountRevision++; }, n => { n.mainDeviceAvailable = false; },
    n => { n.localDeviceId = peer; }, n => { n.devices[1].membershipState = "revoked"; },
  ];
  for (const change of cases) {
    const { network, pairing, review, confirmation } = fixture(); change(network);
    assert.equal(isConfirmedPairingReview(confirmation, review, pairing, network, now), false);
  }
});

test("a proof for another peer or an authority-claiming receipt cannot enable approval", () => {
  for (const patch of [
    { fingerprint: fingerprint("33") }, { paired: true }, { peerCount: 1 }, { transportReady: true },
  ]) {
    const { network, pairing, review, confirmation } = fixture();
    pairing.proof = { ...pairing.proof!, ...patch } as PairingState["proof"];
    assert.equal(isConfirmedPairingReview(confirmation, review, pairing, network, now), false);
  }
  const { network, pairing, review } = fixture();
  pairing.session!.peerFingerprint = fingerprint("33");
  assert.equal(isBoundDeviceApprovalReview(review, pairing, network, now), false);
});

test("review expiry at the click boundary blocks a previously valid confirmation", () => {
  const { network, pairing, review, confirmation } = fixture();
  assert.equal(isConfirmedPairingReview(confirmation, review, pairing, network, review.expiresAt - 1), true);
  assert.equal(isConfirmedPairingReview(confirmation, review, pairing, network, review.expiresAt), false);
});

test("comparison instructions and explicit confirmation are available in all supported UI languages", () => {
  for (const language of ["de", "en", "es", "ru"]) {
    const copy = accountMeshCopy(language);
    for (const key of ["comparisonLabel", "comparisonHelp", "comparisonConfirm", "comparisonChanged"] as const) {
      assert.ok(copy[key].trim().length > 5, language + ": " + key);
    }
    if (language !== "en") assert.notEqual(copy.comparisonConfirm, accountMeshCopy("en").comparisonConfirm);
  }
});
