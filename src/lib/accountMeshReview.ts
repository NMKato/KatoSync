// Created by NMKato Solutions
// Bind the visible comparison to the exact native review and current signed exchange.
import { eligiblePeer, type AccountNetwork } from "./accountMeshContract.ts";
import { validEasyMeshSession } from "./meshEasyPairing.ts";
import type { PairingState } from "./accountMeshPairing.ts";

export interface DeviceApprovalReview {
  version: 1; reviewId: string; peerDeviceId: string; peerFingerprint: string;
  expectedRevision: number; expiresAt: number; proofReady: true; comparisonCode: string;
}
export interface PairingReviewConfirmation {
  reviewId: string; requestId: string; comparisonCode: string;
}
const comparisonCode = (value: unknown): value is string =>
  typeof value === "string" && value.length === 14 && /^[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}$/.test(value);

export function isBoundDeviceApprovalReview(
  value: unknown, pairing: PairingState, network: AccountNetwork | null, now: number,
): value is DeviceApprovalReview {
  if (!value || typeof value !== "object" || Array.isArray(value) || !network ||
      pairing.phase !== "review" || !pairing.session || !pairing.proof ||
      !Number.isSafeInteger(now) || !validEasyMeshSession(pairing.session, now)) return false;
  const review = value as Partial<DeviceApprovalReview>, { session, proof } = pairing;
  const peer = eligiblePeer(network, session.peerDeviceId);
  const own = network.devices.find(device => device.deviceId === network.localDeviceId);
  return !!peer && !!own && peer.ownerUserId === network.ownerId && own.ownerUserId === network.ownerId &&
    session.localDeviceId === network.localDeviceId && session.peerFingerprint === peer.fingerprint &&
    review.version === 1 && typeof review.reviewId === "string" && /^[A-Za-z0-9_-]{8,160}$/.test(review.reviewId) &&
    review.peerDeviceId === session.peerDeviceId && review.peerFingerprint === session.peerFingerprint &&
    review.expectedRevision === network.accountRevision && review.proofReady === true &&
    Number.isSafeInteger(review.expiresAt) && review.expiresAt! > now &&
    review.expiresAt! <= now + 300_000 && review.expiresAt! <= session.expiresAtMs &&
    proof.paired === false && proof.peerCount === 0 && proof.transportReady === false &&
    proof.fingerprint === peer.fingerprint && comparisonCode(proof.comparisonCode) &&
    comparisonCode(review.comparisonCode) && review.comparisonCode === proof.comparisonCode;
}

export function isConfirmedPairingReview(
  confirmation: PairingReviewConfirmation | null, review: unknown,
  pairing: PairingState, network: AccountNetwork | null, now: number,
): boolean {
  return !!confirmation && isBoundDeviceApprovalReview(review, pairing, network, now) &&
    confirmation.reviewId === review.reviewId && confirmation.requestId === pairing.session!.requestId &&
    confirmation.comparisonCode === review.comparisonCode;
}
