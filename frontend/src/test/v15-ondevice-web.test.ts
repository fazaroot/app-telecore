import { describe, expect, it } from 'vitest'
import {
  getOnDeviceConnection,
  getOnDeviceSpecs,
  getOnDeviceStatus,
  isOnDeviceBackendAvailable,
  runOnDeviceSelfTest,
  startOnDeviceBackend,
} from '../api/onDeviceBackend'

/**
 * v1.5: di web/non-Android, wrapper plugin harus mengembalikan status
 * "tidak tersedia" secara jujur tanpa throw.
 */
describe('backend perangkat di web (v1.5)', () => {
  it('tidak tersedia dan tidak throw', async () => {
    expect(isOnDeviceBackendAvailable()).toBe(false)

    const specs = await getOnDeviceSpecs()
    expect(specs.available).toBe(false)
    expect(specs.gate).toBeNull()

    const status = await getOnDeviceStatus()
    expect(status.available).toBe(false)
    expect(status.state).toBe('unavailable')
    expect(status.running).toBe(false)

    const started = await startOnDeviceBackend()
    expect(started.state).toBe('unavailable')

    expect(await getOnDeviceConnection()).toBeNull()
  })

  it('self-test di web gagal jujur dengan pesan tidak tersedia', async () => {
    const result = await runOnDeviceSelfTest({ sleep: async () => {} })
    expect(result.ok).toBe(false)
    expect(result.raw).toContain('GAGAL')
  })
})
