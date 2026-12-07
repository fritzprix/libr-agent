import { describe, it, expect } from 'vitest';
import {
  calculateTokensPerSecond,
  isPositiveFiniteDuration,
} from '../utils';
import { TokenUsage } from '../types';

describe('AI Service Utils', () => {
  describe('isPositiveFiniteDuration', () => {
    it('accepts positive finite durations', () => {
      expect(isPositiveFiniteDuration(1)).toBe(true);
      expect(isPositiveFiniteDuration(0)).toBe(false);
      expect(isPositiveFiniteDuration(undefined)).toBe(false);
      expect(isPositiveFiniteDuration(Number.NaN)).toBe(false);
    });
  });

  describe('calculateTokensPerSecond', () => {
    it('should calculate correct rate', () => {
      const usage: TokenUsage = {
        promptTokens: 10,
        completionTokens: 100,
        totalTokens: 110,
      };
      const durationMs = 2000;
      expect(calculateTokensPerSecond(usage, durationMs)).toBe(50); // 100 / 2 * 1000 = 50
    });

    it('should return 0 if duration is 0', () => {
      const usage: TokenUsage = {
        promptTokens: 10,
        completionTokens: 100,
        totalTokens: 110,
      };
      expect(calculateTokensPerSecond(usage, 0)).toBe(0);
    });

    it('should return 0 if completion tokens is 0', () => {
      const usage: TokenUsage = {
        promptTokens: 10,
        completionTokens: 0,
        totalTokens: 10,
      };
      expect(calculateTokensPerSecond(usage, 2000)).toBe(0);
    });
  });
});
