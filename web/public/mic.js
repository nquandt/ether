// The part of the microphone that runs beside the page: it passes the sound
// on in pieces of about a tenth of a second. src/lib/mic.ts has the rest.
const SIZE = 4096;

class Mic extends AudioWorkletProcessor {
  constructor() {
    super();
    this.piece = new Float32Array(SIZE);
    this.at = 0;
  }

  process([input]) {
    const sound = input[0];
    if (!sound) return true;
    for (const s of sound) {
      this.piece[this.at++] = s;
      if (this.at === SIZE) {
        this.port.postMessage(this.piece, [this.piece.buffer]);
        this.piece = new Float32Array(SIZE);
        this.at = 0;
      }
    }
    return true;
  }
}

registerProcessor('ether-mic', Mic);
