// REQ-WEB-014. A supported release can still have no adapter or a disabled
// driver. Probe hardware separately and never infer a successful draw here.
export function floors(ua, androidVersion) {
  let family, version, minimumGL, minimumGPU;
  const safari = ua.match(/Version\/(\d+)(?:\.(\d+))?.*Safari\//);
  const firefox = ua.match(/Firefox\/(\d+)/);
  const chrome = ua.match(/Chrome\/(\d+)/);
  const edge = ua.match(/Edg\/(\d+)/);
  const android = ua.match(/Android (\d+)/);
  let platform = true;
  if (safari) {
    family = /iPhone|iPad|iPod/.test(ua) ? 'ios' : 'safari';
    version = [Number(safari[1]), Number(safari[2] || 0)];
    minimumGL = [16, 4];
    minimumGPU = 26;
  } else if (firefox) {
    family = 'firefox';
    version = [Number(firefox[1]), 0];
    minimumGL = [100, 0];
    minimumGPU = /Windows/.test(ua) ? 141 : 145;
    platform = /Windows|Macintosh/.test(ua);
  } else if (edge || chrome) {
    family = edge ? 'edge' : 'chromium';
    version = [Number((edge || chrome)[1]), 0];
    minimumGL = [96, 0];
    minimumGPU = android ? 121 : 113;
    // Chromium's reduced UA may freeze Android at 10. Prefer UA Client Hints.
    if (android) platform = parseInt(androidVersion || android[1], 10) >= 12;
  } else {
    return {family:'unknown',webgl:false,webgpu:false};
  }
  return {
    family, version, minimumGL, minimumGPU,
    webgl: version[0] > minimumGL[0] ||
      (version[0] === minimumGL[0] && version[1] >= minimumGL[1]),
    webgpu: platform && version[0] >= minimumGPU,
  };
}
