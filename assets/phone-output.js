// Route only OpenWave's processed audio. No microphone, screen or system capture.
(function () {
  const fx = window.owFx;
  if (!fx) return;
  let current;
  function restore() {
    const old = current;
    current = null;
    if (!old) return;
    clearTimeout(old.timer);
    old.pc.onconnectionstatechange = null;
    old.pc.close();
    if (old.bus) {
      old.bus.speaker.gain.value = 1;
      old.bus.master.disconnect(old.gate);
      old.gate.disconnect();
      old.stream.stream.getTracks().forEach(t => t.stop());
    }
  }

  async function offer(sdp, internet) {
    restore();
    const pc = new RTCPeerConnection({iceServers:internet ? [{urls:'stun:stun.cloudflare.com:3478'}] : []});
    const session = current = {pc};
    const close = () => { if (current === session) restore(); };
    session.timer = setTimeout(close, 40000);
    pc.onconnectionstatechange = () => {
      if (['closed','failed','disconnected'].includes(pc.connectionState)) close();
    };
    try {
      await pc.setRemoteDescription({type:'offer',sdp});
      const receivers = pc.getTransceivers();
      if (receivers.length !== 1 || receivers[0].receiver.track.kind !== 'audio') throw Error();
      const bus = await fx.outputBus();
      if (current !== session) return null;
      const stream = bus.ctx.createMediaStreamDestination();
      const gate = bus.ctx.createGain();
      gate.gain.value = 0;
      bus.master.connect(gate);
      gate.connect(stream);
      Object.assign(session,{bus,gate,stream});
      pc.addTrack(stream.stream.getAudioTracks()[0],stream.stream);
      await pc.setLocalDescription(await pc.createAnswer());
      if (pc.iceGatheringState !== 'complete') await new Promise(resolve => {
        const done = () => { clearTimeout(timer); pc.onicegatheringstatechange=null; resolve(); };
        const timer = setTimeout(done, 3500);
        pc.onicegatheringstatechange=()=>{if(pc.iceGatheringState==='complete')done()};
      });
      return current === session ? pc.localDescription.sdp : null;
    } catch {
      close();
      return null;
    }
  }

  function activate() {
    if (!current || current.pc.connectionState !== 'connected' || !current.bus) return false;
    clearTimeout(current.timer);
    current.bus.speaker.gain.value = 0;
    current.gate.gain.value = 1;
    return true;
  }

  const dispose=fx.dispose;
  fx.dispose=()=>{restore();dispose()};
  window.owOutput={offer,activate,restore};
})();
