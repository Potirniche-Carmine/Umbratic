#import "UMUpdateSupport.h"
int main(int argc,char **argv) {
  @autoreleasepool {
    if(argc!=2) return 64;
    return UMRunUpdateInstallJob([NSString stringWithUTF8String:argv[1]]);
  }
}
