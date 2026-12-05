#import <Foundation/Foundation.h>
@interface UMUpdater : NSObject
+ (instancetype)shared;
- (void)prepare:(NSString *)tag;
- (NSDictionary *)state;
- (void)install;
@end
