package com.telecore.app;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

/**
 * Unit test JVM untuk SupervisorPolicy (v1.6): backoff 30/60/120/300 detik,
 * batas 5 restart per jendela bergeser 1 jam, dan penekanan restart oleh
 * user stop / supervisor nonaktif.
 */
public class SupervisorPolicyTest {

    private static final long T0 = 1_700_000_000_000L;
    private static final long SECOND = 1000L;
    private static final long MINUTE = 60_000L;
    private static final long HOUR = 3_600_000L;

    private SupervisorPolicy startedPolicy() {
        SupervisorPolicy policy = new SupervisorPolicy();
        policy.onUserStart(T0);
        return policy;
    }

    @Test
    public void healthy_doesNotRestart() {
        SupervisorPolicy policy = startedPolicy();
        SupervisorPolicy.Decision decision = policy.evaluate(T0 + MINUTE, true, true);
        assertEquals(SupervisorPolicy.Action.NONE, decision.action);
        assertEquals(SupervisorPolicy.CHECK_INTERVAL_MS, decision.nextCheckDelayMs);
        assertEquals(0, policy.getConsecutiveHealthFailures());
    }

    @Test
    public void nativeDead_triggersRestart() {
        SupervisorPolicy policy = startedPolicy();
        SupervisorPolicy.Decision decision = policy.evaluate(T0 + MINUTE, false, false);
        assertEquals(SupervisorPolicy.Action.RESTART, decision.action);
        assertEquals(SupervisorPolicy.REASON_NATIVE_STOPPED, decision.reason);
    }

    @Test
    public void healthFailsOnce_noRestart_twice_restarts() {
        SupervisorPolicy policy = startedPolicy();
        SupervisorPolicy.Decision first = policy.evaluate(T0 + MINUTE, true, false);
        assertEquals(SupervisorPolicy.Action.NONE, first.action);

        SupervisorPolicy.Decision second = policy.evaluate(T0 + 2 * MINUTE, true, false);
        assertEquals(SupervisorPolicy.Action.RESTART, second.action);
        assertEquals(SupervisorPolicy.REASON_HEALTH_FAILED, second.reason);
    }

    @Test
    public void healthOk_resetsConsecutiveFailures() {
        SupervisorPolicy policy = startedPolicy();
        assertEquals(
                SupervisorPolicy.Action.NONE,
                policy.evaluate(T0 + MINUTE, true, false).action);
        policy.recordHealthOk(T0 + 2 * MINUTE);
        // Kegagalan berikutnya adalah kegagalan pertama lagi, bukan kedua.
        assertEquals(
                SupervisorPolicy.Action.NONE,
                policy.evaluate(T0 + 3 * MINUTE, true, false).action);
        assertEquals(1, policy.getConsecutiveHealthFailures());
    }

    @Test
    public void backoff_30_60_120_300() {
        SupervisorPolicy policy = startedPolicy();

        // Restart ke-1: tanpa backoff.
        assertEquals(
                SupervisorPolicy.Action.RESTART,
                policy.evaluate(T0, false, false).action);
        policy.recordRestart(T0, SupervisorPolicy.REASON_NATIVE_STOPPED);

        // Backoff 30s setelah restart ke-1.
        SupervisorPolicy.Decision waiting = policy.evaluate(T0 + 29 * SECOND, false, false);
        assertEquals(SupervisorPolicy.Action.NONE, waiting.action);
        assertEquals(SupervisorPolicy.REASON_BACKOFF, waiting.reason);
        assertEquals(SECOND, waiting.nextCheckDelayMs);
        assertEquals(
                SupervisorPolicy.Action.RESTART,
                policy.evaluate(T0 + 30 * SECOND, false, false).action);
        policy.recordRestart(T0 + 30 * SECOND, SupervisorPolicy.REASON_NATIVE_STOPPED);

        // Backoff 60s setelah restart ke-2.
        assertEquals(
                SupervisorPolicy.Action.NONE,
                policy.evaluate(T0 + 89 * SECOND, false, false).action);
        assertEquals(
                SupervisorPolicy.Action.RESTART,
                policy.evaluate(T0 + 90 * SECOND, false, false).action);
        policy.recordRestart(T0 + 90 * SECOND, SupervisorPolicy.REASON_NATIVE_STOPPED);

        // Backoff 120s setelah restart ke-3.
        assertEquals(
                SupervisorPolicy.Action.NONE,
                policy.evaluate(T0 + 209 * SECOND, false, false).action);
        assertEquals(
                SupervisorPolicy.Action.RESTART,
                policy.evaluate(T0 + 210 * SECOND, false, false).action);
        policy.recordRestart(T0 + 210 * SECOND, SupervisorPolicy.REASON_NATIVE_STOPPED);

        // Backoff 300s setelah restart ke-4; restart ke-5 memakai 300s.
        assertEquals(
                SupervisorPolicy.Action.NONE,
                policy.evaluate(T0 + 509 * SECOND, false, false).action);
        assertEquals(
                SupervisorPolicy.Action.RESTART,
                policy.evaluate(T0 + 510 * SECOND, false, false).action);
        policy.recordRestart(T0 + 510 * SECOND, SupervisorPolicy.REASON_NATIVE_STOPPED);
        assertEquals(5, policy.restartCountInWindow(T0 + 510 * SECOND));
    }

    @Test
    public void sixthRestartWithinHour_blocked() {
        SupervisorPolicy policy = startedPolicy();
        long[] restartTimes = {T0, T0 + 30 * SECOND, T0 + 90 * SECOND, T0 + 210 * SECOND, T0 + 510 * SECOND};
        for (long restartAt : restartTimes) {
            assertEquals(
                    SupervisorPolicy.Action.RESTART,
                    policy.evaluate(restartAt, false, false).action);
            policy.recordRestart(restartAt, SupervisorPolicy.REASON_NATIVE_STOPPED);
        }
        // Backoff 300s sudah lewat, tetapi 5 restart masih dalam 1 jam.
        SupervisorPolicy.Decision sixth = policy.evaluate(T0 + 810 * SECOND, false, false);
        assertEquals(SupervisorPolicy.Action.NONE, sixth.action);
        assertEquals(SupervisorPolicy.REASON_RATE_LIMITED, sixth.reason);
    }

    @Test
    public void afterWindowSlides_restartAllowedAgain() {
        SupervisorPolicy policy = startedPolicy();
        long[] restartTimes = {T0, T0 + 30 * SECOND, T0 + 90 * SECOND, T0 + 210 * SECOND, T0 + 510 * SECOND};
        for (long restartAt : restartTimes) {
            policy.evaluate(restartAt, false, false);
            policy.recordRestart(restartAt, SupervisorPolicy.REASON_NATIVE_STOPPED);
        }
        assertEquals(
                SupervisorPolicy.Action.NONE,
                policy.evaluate(T0 + 810 * SECOND, false, false).action);

        // Restart pertama keluar dari jendela 1 jam: tersisa 4 restart.
        long afterWindow = T0 + HOUR + SECOND;
        assertEquals(4, policy.restartCountInWindow(afterWindow));
        assertEquals(
                SupervisorPolicy.Action.RESTART,
                policy.evaluate(afterWindow, false, false).action);
    }

    @Test
    public void userStop_suppressesRestart_untilManualStart() {
        SupervisorPolicy policy = startedPolicy();
        policy.onUserStop();
        assertTrue(policy.isUserStopped());
        assertEquals(
                SupervisorPolicy.Action.NONE,
                policy.evaluate(T0 + MINUTE, false, false).action);
        assertEquals(
                SupervisorPolicy.Action.NONE,
                policy.evaluate(T0 + 2 * MINUTE, false, false).action);

        policy.onUserStart(T0 + 3 * MINUTE);
        assertEquals(
                SupervisorPolicy.Action.RESTART,
                policy.evaluate(T0 + 3 * MINUTE, false, false).action);
    }

    @Test
    public void supervisorDisabled_suppressesRestart() {
        SupervisorPolicy policy = startedPolicy();
        policy.setEnabled(false);
        SupervisorPolicy.Decision decision = policy.evaluate(T0 + MINUTE, false, false);
        assertEquals(SupervisorPolicy.Action.NONE, decision.action);
        assertEquals(SupervisorPolicy.REASON_SUPERVISOR_DISABLED, decision.reason);

        policy.setEnabled(true);
        assertEquals(
                SupervisorPolicy.Action.RESTART,
                policy.evaluate(T0 + 2 * MINUTE, false, false).action);
    }

    @Test
    public void notExpectedRunning_noRestart() {
        SupervisorPolicy policy = new SupervisorPolicy();
        SupervisorPolicy.Decision decision = policy.evaluate(T0, false, false);
        assertEquals(SupervisorPolicy.Action.NONE, decision.action);
        assertEquals(SupervisorPolicy.REASON_NOT_EXPECTED, decision.reason);
    }

    @Test
    public void userStart_resetsBackoff() {
        SupervisorPolicy policy = startedPolicy();
        policy.evaluate(T0, false, false);
        policy.recordRestart(T0, SupervisorPolicy.REASON_NATIVE_STOPPED);
        assertEquals(
                SupervisorPolicy.Action.NONE,
                policy.evaluate(T0 + 10 * SECOND, false, false).action);

        // Start manual mereset backoff: restart boleh segera.
        policy.onUserStart(T0 + 10 * SECOND);
        assertEquals(
                SupervisorPolicy.Action.RESTART,
                policy.evaluate(T0 + 10 * SECOND, false, false).action);
    }

    @Test
    public void backoffTable_matchesSpec() {
        assertEquals(0L, SupervisorPolicy.backoffAfterRestartCount(0));
        assertEquals(30_000L, SupervisorPolicy.backoffAfterRestartCount(1));
        assertEquals(60_000L, SupervisorPolicy.backoffAfterRestartCount(2));
        assertEquals(120_000L, SupervisorPolicy.backoffAfterRestartCount(3));
        assertEquals(300_000L, SupervisorPolicy.backoffAfterRestartCount(4));
        assertEquals(300_000L, SupervisorPolicy.backoffAfterRestartCount(5));
    }
}
