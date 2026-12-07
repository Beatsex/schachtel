// Headless Dragonfly Plate renderer: impulse in, stereo IR (32-bit float WAV) out.
#include "DistrhoPluginInfo.h"
#include "DSP.hpp"
#include <cstdio>
#include <vector>
#include <cstring>
static void wav(const char*p,const std::vector<float>&l,const std::vector<float>&r,int sr){
  FILE*f=fopen(p,"wb");uint32_t n=l.size(),dl=n*8,v;uint16_t s;
  fwrite("RIFF",1,4,f);v=36+dl;fwrite(&v,4,1,f);fwrite("WAVEfmt ",1,8,f);v=16;fwrite(&v,4,1,f);
  s=3;fwrite(&s,2,1,f);s=2;fwrite(&s,2,1,f);v=sr;fwrite(&v,4,1,f);v=sr*8;fwrite(&v,4,1,f);s=8;fwrite(&s,2,1,f);s=32;fwrite(&s,2,1,f);
  fwrite("data",1,4,f);fwrite(&dl,4,1,f);
  for(uint32_t i=0;i<n;i++){fwrite(&l[i],4,1,f);fwrite(&r[i],4,1,f);}fclose(f);}
int main(int argc,char**argv){
  int pi=atoi(argv[1]);const char*out=argv[2];double sr=48000;uint32_t N=(uint32_t)(sr*atof(argv[3]));
  DragonflyReverbDSP dsp(sr);
  for(int i=0;i<paramCount;i++)dsp.setParameterValue(i,presets[pi].params[i]);
  dsp.setParameterValue(paramDry,0);dsp.setParameterValue(paramWet,100);
  std::vector<float>inL(N,0),inR(N,0),oL(N),oR(N);inL[0]=1;inR[0]=1;
  const float*in[2]={inL.data(),inR.data()};float*o[2]={oL.data(),oR.data()};
  dsp.run(in,o,N);wav(out,oL,oR,(int)sr);return 0;}
