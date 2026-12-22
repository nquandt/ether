import { describe, expect, it } from 'vitest';
import { readableError, safeLine, sentence } from './failure';

describe('readableError', () => {
  it('reads the message out of a model service answer', () => {
    expect(readableError('400: {"message":"Bad key","type":"invalid_request_error"}')).toBe('Bad key (error 400)');
    expect(readableError('429 Too Many Requests {"error":{"message":"Slow down"}}')).toBe('Slow down (error 429)');
    expect(readableError('{"error":"no model"}')).toBe('no model');
    expect(readableError('401: {"message":"The key is wrong."}')).toBe('The key is wrong (error 401).');
  });
  it('keeps plain text and JSON with no message as it is', () => {
    expect(readableError('The sandbox ran out of memory')).toBe('The sandbox ran out of memory');
    expect(readableError('500: {"code":1}')).toBe('500: {"code":1}');
    expect(readableError('500: {not json}')).toBe('500: {not json}');
  });
});

describe('safeLine', () => {
  it('names the saved steps and the branch or PR', () => {
    expect(safeLine(8, 'rook/bil-212', '')).toBe('Safe: steps 1 to 7 are saved. The work so far is on rook/bil-212. No PR yet.');
    expect(safeLine(2, null, 'PR #12')).toBe('Safe: step 1 is saved. The PR #12 is safe.');
    expect(safeLine(2, null, '2 PRs')).toBe('Safe: step 1 is saved. The 2 PRs are safe.');
    expect(safeLine(1, null, '')).toBe('Safe: nothing ran yet. No PR yet.');
  });
});

describe('sentence', () => {
  it('ends a text only once', () => {
    expect(sentence('The key is wrong')).toBe('The key is wrong.');
    expect(sentence('The key is wrong.')).toBe('The key is wrong.');
  });
});
